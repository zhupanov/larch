# Supply Chain, Credentials, and Services

This document is the canonical security reference for larch release provenance,
dependency controls, bootstrap and upgrade verification, credential handling,
transport policy, and typed external service boundaries. The root
[`SECURITY.md`](../../SECURITY.md) keeps the public summary.

Use the existing operational and architecture documents with this reference:

- [`docs/installation-and-setup.md`](../installation-and-setup.md) owns
  credential setup, installation, and upgrade instructions.
- [`docs/configuration-and-permissions.md`](../configuration-and-permissions.md)
  owns credential-related environment variable configuration.
- [`ARCHITECTURE.md`](../../ARCHITECTURE.md) owns dependency direction, adapter
  structure, and release constraints.
- The [GitHub service inventory](../github-service-inventory.md),
  [GitLab service inventory](../gitlab-service-inventory.md), and
  [Google service inventory](../google-service-inventory.md) record current
  operation owners and historical cutover evidence.

## Supply Chain

### Dependency controls

Rust dependencies are reproducible through the tracked `Cargo.lock` and pinned
`rust-toolchain.toml`. CI's required `rust-gate` runs a
checksum-pinned `cargo-deny` release against `deny.toml`. After a merge, a
full-SHA-pinned action runs the same release. It rejects known advisories,
unapproved licenses, duplicate versions, wildcard requirements, and unapproved
registries or Git sources. [`ARCHITECTURE.md`](../../ARCHITECTURE.md#dependency-policy)
owns contributor instructions for dependency changes.

The locked Rustls version includes the fix for
[RUSTSEC-2026-0285](https://rustsec.org/advisories/RUSTSEC-2026-0285), which
rejects TLS 1.3 handshake messages received at the wrong encryption level.

The workspace requires `serde_json` 1.0.157 or later. This covers the fixes
for [raw JSON validation](https://rustsec.org/advisories/RUSTSEC-2026-0649.html),
[nesting limits](https://rustsec.org/advisories/RUSTSEC-2026-0650.html) and
[map key errors](https://rustsec.org/advisories/RUSTSEC-2026-0659.html).

### CI tool bootstrap and caches

`.github/main-cache-inventory.json` is the cache-class inventory. Its canonical
key definitions live in `.github/actions/main-cache-keys/action.yaml`; every
validation restore and every trusted publication uses those same exact keys.
A restore of the lint or coverage dependencies in a pull request, or in `CI` after a
merge, may also fall back
to the newest cache with the same toolchain and profile prefix.
Actions cache version identity also binds the declared cache path. Lookup-only
publisher probes and saves therefore use the exact validation restore paths.
Temporary candidate and verification paths begin only after a genuine miss;
the publisher materializes the verified payload at its canonical path before
saving it. This prevents either a false publisher miss from requesting an
artifact that a cache-hit validation run correctly did not stage or a
path-distinct save that validation cannot restore.
The `CI` workflow handles pull requests, merge groups, and manual diagnosis,
and checks each push to `main` once more, with its Rust test jobs and through
`.github/workflows/after-merge.yaml`. It is read-only for production caches. A
push to `main` also runs
`.github/workflows/main-cache-publication.yaml`, whose admission job refuses
any event or ref other than `push` or `workflow_dispatch` on
`refs/heads/main`.

The publisher has only the `contents: read` permission, and `actions: read` in
the two jobs that read the merge-group run. In its `main-cache-publication`
concurrency group a run goes on to its end, and only the newest of the waiting
ones follows. Lightweight classes
(pre-commit packages, agent tools, and gitleaks) are populated
directly on exact misses. Those jobs install or verify their pinned inputs and
save the matching cache, but deliberately do not run a lint, test, or secret
scan.

Rust CI caches Cargo registry and Git inputs separately from compiler output.
Their versioned keys bind the runner operating system and architecture,
lockfile, root and crate manifests, and pinned toolchain. The lint dependency
cache is a separate `target/debug` entry; `cargo clean --workspace` removes
workspace products before it can become a candidate. The coverage
compiler-dependency cache is a separate, versioned `target/llvm-cov-target`
class with a reviewed 2,000,000,000-byte dependency-only limit. Its exact key
also binds target triple, coverage tool, compiler-profile values, feature mode,
linker choice, Cargo configuration, and schema. Any bound above 2 GiB needs
explicit PR evidence that transfer cost remains net-positive.

The Rust scan of CodeQL has a cache of its own, `codeql-rust-deps`: the Cargo registry,
and the macros and build scripts of the dependencies, which the extractor compiles its
own way. `.github/workflows/codeql.yaml` runs only for a push to `main`; it restores
the exact key, and saves it after a complete Rust scan that missed it. The key also binds
that workflow, and with it the CodeQL version. That job alone
both uses a cache and may write to code scanning.

The lint and coverage dependency keys end with a digest of the Cargo manifests,
lockfile, and configuration. The digest leaves out the workspace version, so a
release publishes no new cache. A dependency update does change it, so pull
requests and the push run of `CI` pass the rest of the key as a `restore-keys` fallback. The fallback still binds the
runner, the toolchain file, and the compiler profile. Cargo's fingerprints
decide which restored dependencies match the checkout, and Cargo compiles the
others. `main-cache-keys` emits the fallback only for those two, so
a publisher or a merge-group producer never starts from an inexact cache, nor does
`Main from nothing`, which builds each merged commit and runs Clippy on it again. A
missing or older cache costs time and skips no check. CI stops a stalled cache
download after two minutes and deletes a partly extracted dependency cache
before it compiles.

The `agent-sync`, `contains-pins`, and `test-harnesses` jobs restore no cache
and compile none of its Rust packages. They run the `larch` that the same run built of the same
commit, which `rust-test-programs` checks by commit and checksum. When that
build did not succeed, they fail.

The trusted publisher's `main-cache-merge-group-source` job uses the same
exact, read-only Cargo-input and lint-dependency restores before it invokes the
typed resolver against its checked-out final `main`. Its summary records both
cache-hit values and resolver seconds; together with the canonical key in the
cache action evidence, those values support comparable exact-hit and
Cargo-graph-miss samples. The job does not save a cache or run a restored
workspace executable; an unavailable exact cache rebuilds the resolver from
that checkout.

On a successful merge-group run, an exact miss may stage a candidate artifact.
The publisher uses `larch ci-timing merge-group-source`, a typed Actions
operation, to prove that the newly landed `main` SHA has exactly one successful
`CI` merge-group run for that SHA and that its `rust-coverage` aggregate,
`rust-full cache candidates` cache producer, and `rust-lint` cache producer succeeded.
The resolver accepts only a lowercase 40-character
commit SHA, queries at most 100 completed `ci.yaml` merge-group runs filtered
to that SHA, fails on missing or ambiguous evidence, and emits only that run's
numeric identifier. The publisher then downloads only named artifacts from
that run. Before a candidate reaches an Actions cache, the publisher checks its
schema, cache class, canonical key, and key-input digest (the SHA-256 of that
full canonical key), source SHA, producer job, merge-queue ref, artifact name
and deterministic payload digest, declared tool versions, maximum byte bound,
manifest member paths, regular-file shape, checksums, modes, and bounded
nanosecond modification times. The versioned manifest binds each timestamp into
the payload digest. Promotion restores modes and exact modification times
through pinned regular-file descriptors, then verifies both values. Symlinks,
unsafe timestamps, and unexpected tree entries fail closed. Cargo inputs, Rust
lint dependencies, and coverage dependencies use freshness-versioned cache keys
so a cache created before timestamp restoration cannot satisfy an exact hit.
Candidate artifact uploads explicitly retain hidden files: the manifest binds
every regular payload member, including dot-prefixed Cargo cache entries, so a
transport that silently omits one cannot publish a partial cache payload.
Cache data is never an artifact-provenance substitute and a cache hit never
skips correctness checks or artifact handoff.

Before staging the coverage target candidate, the validation workflow uploads
the verified Linux executable, removes profile data,
reports, timing output, and workspace products, verifies that no workspace
binary or test executable remains, and uploads its directory inventory. The
publisher repeats executable digest and version checks for the pinned Cargo
tools before saving them.

The publisher takes one of two paths for the Rust classes, by whether `main` has
a merge queue. The owner's type doesn't tell: an organization's repository may
have none. `main-cache-production-path` asks GitHub once, with `contents: read`,
through `.github/actions/main-merge-queue` and the GraphQL field `mergeQueue(branch: "main")`. That field shows a queue
from a ruleset and one from classic branch protection. The REST endpoint for
branch rules leaves out the classic one, whose own endpoint refuses the workflow's
token. The same query has to show `main` itself, since a missing branch also
answers that it has no queue. An answer that is missing, refused, or malformed
after three attempts fails the job. Then the publisher neither compiles nor promotes a Rust cache.

With a queue, the publisher promotes candidates as described above. Without one,
it skips the probe, merge-group resolution and candidate promotion. Two jobs
replace them for compiler dependencies. On an
exact-key miss, `main-cache-rust-lint-deps` runs Clippy and builds `larch`, and
`main-cache-coverage-target` compiles the coverage workspace through the shared
coverage action. Both compile the checked-out `main` commit from an empty target
directory, remove workspace products, and save the result. They run no test and
read no artifact or cache from a pull request. They hold only `contents: read`.
A coverage cache above its limit fails the job. The Cargo-input, coverage-tool, and `trusted-main-rust-policy`
classes stay unpublished there, so CI downloads the first two. No pull-request artifact substitutes for a trusted producer.

The `Main compile state` workflow saves rustc's incremental state of the three
builds of test programs and of Clippy, one for each part and commit, under keys that hold the
toolchain, the compiler settings and the dependencies. It runs for a push to
`main` or a manual run on `main`, refuses every other ref, and has only
`contents: read`. No workflow that a pull request runs saves a cache. The state
holds no program and none of Cargo's fingerprints, so Cargo still calls rustc for
each of larch's crates, and rustc compares its sources by content. Release builds
do not use it.

GitHub [scopes each cache to the ref that created it](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching).
A run can restore caches from its own ref, a pull request's base branch, and the
default branch. A cache saved by a pull request run belongs to its merge ref, so
neither `main` nor another pull request can restore it. The checksums in a compile
state show that it is whole, not who made it. A pull request whose own workflow
saves a false one can deceive its own checks, as it can by changing them. After the
merge no build reads that one: `main` can restore only its own caches. The builds of
`CI` for a push to `main` take a state only when its key names another commit and it
was finished before the pushed commit was made. The workflow `Main from nothing` reads no state and runs the same tests, so
it shows a fault that a state would hide. Clippy takes no state after a merge. In `CI`
it may start from earlier dependencies, and in `Main from nothing` it runs again
without them. The policy scan and the coverage run in `CI` alone, with programs whose
build may have started from either. Only a run on
`refs/heads/main` can write a cache that other pull requests restore. A job that
signs or publishes a release restores no Actions cache.

Apart from those `main` jobs, the only manual compiler-output publication is an explicitly selected,
main-ref coverage-target benchmark. Its job is gated to `workflow_dispatch` on
`refs/heads/main`, uses a separate `coverage-target-deps-benchmark-*` key, and
accepts a decimal size bound no greater than 2 GiB. It cannot run from a pull
request, shares no key with the production cache, and cannot make the
production path restore or publish a target cache. During that benchmark
dispatch, the full shard and policy path remains the cache-off control. The
first zero-bound run measures and inventories dependencies without saving;
later benchmark runs use
that measured bound to compare warm candidates against the concurrent normal
coverage control. This scoped measurement exception does not change the
trusted-main production-publication rule.

CI does not delete Actions caches as part of this policy. A future collector
must first establish repository quota pressure or eviction of useful immutable
entries, limit deletion to this repository's versioned Rust-cache prefixes,
protect current keys, run only from a scheduled or manual trusted event, and
exercise selection offline before a network mutation.

`cargo-nextest` and `cargo-llvm-cov` are independent, versioned Linux tool
caches. Only a merge-queue run looks for them, since only a merge queue has them
saved. On a miss, and in every other run, CI downloads the exact pinned release
archive with bounded retries and timeouts, verifies its SHA-256 before extraction, accepts only the
expected regular archive member, and installs it with an explicit mode. Before
use, including after a cache restore, CI verifies the installed binary SHA-256
and reported version. The trusted publisher repeats those checks before saving
an artifact-derived tool cache. Coverage timing artifacts explicitly record
cache restore and whether candidate staging ran or was skipped; a manual
dispatch is validation-read-only except for the separately named, main-only
target-cache benchmark described above. CI has no `cargo install` fallback for
either tool.

The dedicated `gitleaks` job derives the history boundary with `git`, in the
action named below, and builds nothing. It takes the merge base of the checked-out `HEAD` and `origin/main`
when there is one, and falls back only to `HEAD^`; it fails closed if neither
exists. On a pull request, `gitleaks` and `trufflehog` fetch only recent
history, through `.github/actions/pull-request-history`. That action accepts a
shallow history only when every commit that either job scans has its parents, so
each diff is the same as in the full history. Otherwise it fetches the full
history, and fails when it can't. Other events always fetch the full history.
After each merge the jobs `secrets` and `secrets-verified` of
`.github/workflows/after-merge.yaml` run the two scanners over every commit of
`main`, with the same pins and checks. TruffleHog does it in three parts on machines of
their own. Each begins after the commit where the one before ends, and the last one
ends with the merged commit, so together they read every commit that one scan would.
The gitleaks scanner itself remains a fixed
Linux `v8.30.1` release with a fixed archive SHA-256 and extracted-binary
SHA-256 in the workflow. The cache key binds the runner OS and architecture,
scanner version, and binary digest. On every restore, the job requires real
cache directories and a regular non-symlink binary with the expected SHA-256
and reported version. Before each scan, it rechecks the binary's regular-file
shape, SHA-256, and reported version. A miss or invalid entry downloads only
over HTTPS (including
redirects), with bounded retries, timeouts, and a 16 MiB archive-size cap; it
verifies the archive digest, then
requires the exact `LICENSE`, `README.md`, and `gitleaks` member allowlist,
extracts only the regular `gitleaks` member into a private temporary directory,
verifies the binary digest, and installs it with mode `0755`. Invalid material
is never executed. The scanner inherits only its execution prerequisites
(`PATH`, `HOME`, `TMPDIR`, and `LANG`) plus noninteractive Git behavior; GitHub
and service-credential environment variables are not passed to it.

The trusted publisher may save the scanner cache only after this bootstrap
verification succeeds on `main` and only on a primary-key miss. It performs no
scan. Pull requests and other validation events may restore a cache entry but
cannot publish one, so a pull-request-provided executable cannot cross into the
trusted-main cache. The validation job retains the checkout described above,
the working-tree `--no-git` scan, and the bounded `<merge-base>..HEAD` history
scan as independent required steps. Its named workflow steps and cache-hit summary
record the checkout, preparation, working-tree, and history timing phases for
cold and warm comparisons.

CodeQL scans `main` after a merge through `.github/workflows/codeql.yaml`, and no
pull request: GitHub Actions files, C and Rust, with the default query suite and
the action pinned by commit, which also fixes the CodeQL version. A merge never
cancels a running scan. Of several waiting ones only the newest is kept. A commit
that is passed over so gets no scan of its own, but the next one scans the whole
tree with its changes. Only the scanning jobs hold `security-events: write`, to
hand in their results. A finding therefore shows after the merge, not before it.
A scan fails until GitHub has taken its results in. The job `findings` then
fails, and with it the run, while an alert is open that is not in test code. Fix
the code, or dismiss the alert with its reason; then the next run is green, or
this one when `findings` runs again. An alert that CodeQL places in test code is a
warning of the run. The log is public and the alerts are not, so it gives only
their numbers, and whether they are in test code. `/implement-epic` reads this run
in its `post-merge` check. For `larch red-main enter` it is a run like any other of a
merge, so one session repairs a red one, without a public word about the alert but
its number. `larch ci main-health` doesn't read it, so no merge of `/implement` waits
for it.

Of the Rust code it scans what larch ships: `.github/codeql/rust.yml` leaves out
the `tests` folders, the files of test modules and the crate `larch-test-support`,
and the extractor runs without `cfg(test)`. Test code never runs at a user. A few
test files whose names don't show it stay in the scan. A contract test fails if
the list leaves out a file that ships. The scan fails if the extractor missed a
file or reported an error, or if it could read many files or macros only in part.
It reads the code as a Linux build with the default features and `test-support`.
So it doesn't see code for macOS alone, nor the three places in `larch-adapters`
that are compiled only without `test-support`. Some queries that only count, for
the makers of CodeQL, are left out too, so the status page of code scanning shows
no line counts for Rust. GitHub gets no copy of the Rust database, which larch
doesn't use. All security queries of the suite run.

Three jobs of each run build the coverage-instrumented test programs and `larch`
from the checked-out commit. Each uploads an archive with the commit, SHA-256
checksums, and the pinned test tools whose checksums it verified. The jobs that
run these programs download them by name from their own run alone: no step names
a run ID or a token, and `actions/download-artifact` then sees no other run. They
refuse a missing file, a wrong checksum, another commit, and a set of programs
that lacks a test target of the workspace or has one twice. No archive becomes a
cache. The jobs hold only `contents: read`.

`rust-full-policy` is the only job that runs plugin validation. It also runs the
bootstrap integration harness with the coverage-target executable after
verifying that executable's checksum and version, and the single
repository-policy scan. The harness runs lifecycle start/finalize
through `scripts/larch.sh` and proves profiles cannot escape into the temporary
client repository. The job also runs the findings-classification contract before
the required checks can pass.

The stable `rust-coverage` job first requires the builds, the complete matrix
and the policy job to pass. It downloads the counters of this run by a fixed
prefix, requires exactly those of the policy job and of each numbered shard, and
makes one report with the pinned `cargo-llvm-cov`. A workspace crate without a
line in the report fails it. The 88% line threshold is calculated from the
report's `LF` and `LH` totals, and malformed totals fail closed. The job uploads
the report under the legacy stable artifact and member names.

On an exact Rust-policy miss, `rust-full-cache-candidates` of a successful merge-group
run stages and verifies a policy-cache candidate after the coverage target has
been pruned. No other job can stage or upload that candidate. It verifies
the preserved integration artifact's regular-file shape,
existing SHA-256, Rust-input digest, source SHA, and version before copying it,
then proves the staged executable against that same checksum. Its internal
provenance is the fixed `merge-group` label; pull requests, manual runs, and
other jobs cannot stage a publishable policy candidate. After generic
candidate verification proves the final `main` SHA, the trusted publisher alone
rewrites that one provenance field to `refs/heads/main` and rechecks the bundle.

The `trusted-main-rust-policy` cache is a distinct executable cache, not a
compiler-output cache or an artifact-provenance substitute. Only the trusted
publisher may save it, and only after an exact successful merge-group source
for the newly landed `main` SHA produced the coverage binary in its
`rust-full cache candidates` job and the stable aggregate proved the same-SHA
policy job, which runs the plugin validation. Its exact key binds the runner OS
and architecture plus tracked crate Rust sources (not generated target output),
root and crate manifests, root or crate build scripts, lockfile, toolchain, and
Cargo configuration. It has no restore-key fallback.
The cache is made only with a merge queue, and no job reads it now.

### Release provenance and attestations

`larch release build-assets` compiles the release on the operator's Mac, and
the Rust asset workflow signs it. The command checks out the exact tagged
projection commit in its own worktree, new or prepared as described below. It
requires the tag, `.claude-plugin/plugin.json`, and Cargo workspace version to
agree, and it builds the only supported target, `aarch64-apple-darwin`. The build
gets a fixed environment: a short allowlist of ambient variables, with no
credential, compiler flag, or larch variable. The command refuses an executable
that has the wrong architecture, version, or minimum macOS version, or that
embeds a local path. It packages only `larch` and `LICENSE` with normalized
archive metadata and uploads the archive to the draft Release.

CI tests the release PR on Linux, and the
ruleset of `main` requires those checks, with no bypass. It doesn't ask that the
branch is up to date, so the merged tree can differ from the tested one. The CI
run after the merge tests that tree, also on Linux. No CI job tests on a Mac.

`larch release mac-tests` does that on the operator's Mac: it runs `make validate
TESTS=all` for a commit, without credentials, and records a pass under the commit's
Git tree in the user's cache, `larch/release-mac-tests`. `release merge-candidate`
requires the record of the candidate's tree. `release stage`, before it tags, and
`release finish`, before it publishes a draft, require that of the merged commit's
tree. The tagged projection adds only the generated `plugin/`, which these tests
don't see. A receipt of all tests for the same tree counts as a run. The record guards
against forgetting, not against forging: who can write the user's cache can
make one. On another system than macOS nothing is run or required, and `/release`
tells the operator so before it cuts the release. See
"What covers macOS" in `docs/validate.md`.

`larch release prebuild` can compile the release branch commit earlier, while
its PR is in CI. It uses the same fixed environment and publishes
nothing. Its worktree lives in a mode-`0700` directory under the
user's cache, `larch/release-build`. Every new worktree gets a new path there,
at most one stays, and an exclusive system lock allows one build at a time.

`build-assets` builds in the same place. When it fails or is stopped, its
worktree stays there for the next call. It does not stay when a process of the
build may still write into it, which includes a Cargo call that a signal ended,
or when the content of the executable failed a check. A worktree whose build was
killed is not used.

`build-assets` continues in a worktree that is there only when all of this holds:

- The early build completed, or the failed or stopped `build-assets` ended with
  every process below it.
- An early build's commit has the same Git tree as the merged commit. The tagged
  commit adds only the generated `plugin/`. A worktree that `build-assets` left
  is at exactly the tagged commit.
- With the tagged commit checked out there, the checkout has no modified,
  untracked, or ignored file outside `target/`, and no index flag that hides one.
- Everything the final build needs compiles there at the tagged commit.

Then every step above runs in full: release compile and executable checks. Only
Cargo's compiled output in `target/` carries over. Otherwise `build-assets` replaces what is there with a new worktree. The command prints
which worktree it continues from, or why it starts afresh. It uses a temporary
worktree, which never stays, only when another build holds the place for more
than 40 minutes or the place cannot be used. A success removes the worktree once
the archive is kept. If the archive cannot be kept, the worktree stays for the
next call. After the workflow has signed the archive, the command removes a
worktree of that tagged commit, or of a killed command, that is still there. It
skips this when another build holds the place.
A request to stop ends the running Cargo call with the processes below it. The
next build in the place removes what a killed command left.

A finished archive stays in the same private directory until the workflow has
signed it, so a failed upload does not cost a new build. A rerun uses it only for
the same version, tag, and tagged commit, after checking its size, digest,
layout, and license again.

A release is made by one operator on one Mac. Nothing keeps two Macs from writing to
the same draft; `release finish` refuses a mixed set, but only one that it sees.
On the Mac only one `release build-assets` at a time runs with the same cache
directory (`XDG_CACHE_HOME`, else the one of the account). It begins by cancelling
the unfinished ones among the newest 100 runs for the tag, and waits until they
have ended. Then it deletes what a broken upload left in the draft. After the build
it dispatches the workflow at the tag, and uploads the archive to the draft while
the job compiles. The dispatch passes the archive's metadata fragment, which names
its SHA-256 digest, and the database id of the draft. GitHub answers with the id of
the run, and the command follows only that run. When the upload fails, it cancels
the run. A run that it could not end stops waiting by itself, and the next attempt
cancels it. After the run the draft must still hold the signed archive. The workflow runs on a
GitHub-hosted Linux runner, checks out the tagged commit, and repeats the
version checks. It compiles its own validation executable, `larch-release-check`,
from that commit. That program shares the code of its three checks with `larch
release` and passes the same tests. It has neither the rest of larch nor the
clients of the object stores, so the job that may sign compiles fewer packages.
Its build skips optimization to save time, and it is never published. When the
tag already has a signing run, `larch release build-assets` asks for `larch`
itself, compiled in the same way, in place of the small program. The
signing job restores no Actions cache, so no other run, ref, or job can supply
code that it executes through one. It waits at most 200 rounds of reading
the draft, 3 s apart, for an archive with that digest, and ignores any other. The draft
of the tag must have the dispatched id. It
attests an archive only when the draft's copy matches that fragment exactly, so
replacing the uploaded file alone cannot get it signed. It writes only the
manifest and the checksums to the draft, never the archive, so an old run cannot
replace the archive of a later attempt. Before that write the draft must still hold
the signed archive, and after it exactly the three signed files, by name, state and digest.

An attestation therefore proves that larch's release workflow accepted this
archive for this tag and commit. It does not prove that GitHub compiled it. The
operator's Mac, its Rust toolchain, its Cargo registry cache, and that
private directory are trusted build inputs. So is any account that
can dispatch the workflow at a release tag and write to the draft: it can get an archive of its choosing signed. Such an
account could already push a tag whose workflow signs arbitrary content.

The workflow attests the archive through GitHub artifact attestations. Its
collector accepts only one archive and one metadata fragment for each required
target. It rejects missing, duplicate, empty, unexpected, mismatched, or
non-deterministic inputs. It recomputes archive sizes and SHA-256 digests,
emits the schema-v1 manifest and checksum file, attests all three files,
verifies those attestations through the typed Rust GitHub attestation capability, and
revalidates the final three-file allowlist before upload.

The attestation service verifies only `zhupanator/larch` artifact provenance
and immutable-release attestations. Domain callers cannot set a repository,
workflow, issuer, signer identity, trust root, API path, or absolute URL.
Artifact verification requires a valid Sigstore chain, SCT and Rekor evidence,
the GitHub Actions OIDC issuer, exact release-workflow identity, repository,
tag ref, source commit, `github-hosted` runner evidence, and one matching named
SHA-256 subject. Immutable-release verification uses GitHub's separate trust
root and release identity. It verifies the signed timestamp and signature and
requires the release tag, source commit, repository, and complete unique asset
name and digest set. Missing fields fail closed.

#### Sigstore trust roots

larch loads both trust roots at verification time through TUF, as
`gh attestation verify` does. The public-good root comes from
`https://tuf-repo-cdn.sigstore.dev` and GitHub's root from
`https://tuf-repo.github.com`. Each load starts from the bootstrap `root.json`
that `sigstore-trust-root` embeds for that instance. It follows the signed root
chain and verifies the timestamp, snapshot, and targets metadata: signatures,
thresholds, versions, and expiry. It accepts `trusted_root.json` only when the
file's length and hashes match the signed targets metadata. A Fulcio, TSA, or
Rekor key rotation is a signed target update, so it needs no larch change. A TUF
root-key rotation is followed through the signed root chain. The client follows
at most 31 root versions past the embedded bootstrap. A routine
`sigstore-trust-root` upgrade refreshes the bootstrap. larch adds no key pins or
freshness rules of its own, and callers cannot select a repository, bootstrap,
or root.

The TUF client uses its own HTTP client. That client sends no GitHub
credentials or authorization headers, requires HTTPS, follows no redirects, and bounds each request to a 5 s connect
and 10 s total timeout. A load makes up to three attempts of at most 15 s each,
with 1 s and 2 s backoff. Loading runs inside the GitHub operation deadline and
the caller's cancellation token. Each load builds one verifier per domain, and
an `AttestationOperations` instance reuses it for every bundle it checks.

Nothing is cached on disk, so no writable trust state exists that could block a
later run. In exchange, independent loads share no rollback floor. A network
attacker could replay older metadata only while its signatures remain valid
and the metadata is still unexpired, over HTTPS to the fixed hosts. When TUF is
unreachable or its metadata does not verify, verification fails closed with the
fixed `TrustRoot` diagnostic class. There is no fallback to an embedded or
vendored root. A stale root cannot verify bundles signed after a rotation, and
it might still trust a retired key. Offline tests inject frozen roots through a
test-only constructor. Production code cannot.

One repository identity is trusted at a time. Assets of the earlier
repositories, `character-ai/larch` and `zhupanov/larch`, keep the identity they
were built under. Neither a copied release nor GitHub's redirect after a
transfer changes what was signed. Installation and upgrade verification require
artifacts built and attested by `zhupanator/larch`, so they refuse every release
up to 61.2.0. For those, GitHub also answers a request for the moved
repository's attestations with none.

An executable that is already installed is checked by its version and self-check
only, so it goes on working, also after the rollback of a failed upgrade. What
must verify an earlier release again refuses it: installing an executable that
is missing or damaged, also in a rollback, and finding the release of an epic run
that kept no installation record when another build is running. The way out of an old installation
is the documented move, never a second trusted name.
[Moving from zhupanov/larch](../installation-and-setup.md#moving-from-zhupanovlarch)
has the steps.

API bodies, bundle counts, compressed and decompressed bundle bytes, redirects,
and deadlines are bounded. A response-supplied bundle URL is accepted only on
the exact HTTPS `tmaproduction.blob.core.windows.net/attestations/` path family.
Cross-host redirects, URL credentials, fragments, loops, and hop overruns fail.
Authorization stays on `api.github.com` and is not attached to the bundle-store
request. Errors retain only a fixed class and optional HTTP status. Tokens,
authorization headers, signed query strings, certificate paths, and bundle
content do not enter diagnostics. Release publication consumes this service
directly through its Rust owner. It has no `gh` fallback.

GitHub provenance ties bytes to a commit and workflow, not source or
infrastructure trust. Checksums index integrity, not trust. `/release` merges
the version candidate through the protected merge path, resolves GitHub's recorded
post-merge `main` commit, builds a projection commit with that commit as its
first parent, then tags the projection and uploads only the validated
three-file set to a mutable draft. It rechecks the merge identity, projection
parent, ancestry, and versions, publishes without Latest, verifies every
immutable asset, then promotes. Failures resume the same draft or release.
Published tags and assets never change. Installation verifies separately.

### Release content pin

A release version names one synthetic projection commit, and both halves of an
install derive from it. The projection's first parent is the merged release
commit on `main`; its tree matches that parent except for the generated
`plugin/` subtree. `release stage` records the previous `stable` tip as the
projection's second parent, unless that tip is already an ancestor of the
merged commit, as it is for the first release after the cutover.
`.claude-plugin/marketplace.json` pins its `git-subdir` source to that branch,
so no merge to `main` can change what an install receives.

Before it publishes a draft, and again right before Latest promotion,
`release finish` requires that Latest names no newer version and that `stable`
is missing, names the tagged projection commit, or can fast-forward to it. It
fetches the commit `stable` names before it judges ancestry, and a failed read
or fetch refuses. So resuming an older release can't make Latest and `stable`
name different releases.

`release finish` fast-forwards `stable` to the tagged projection commit last,
only after immutable publication, release and asset attestation verification,
and Latest promotion succeed. It then re-reads the remote branch and fails the
release when the branch does not name the tagged projection commit. The push
carries no force and no lease. The projection's ancestry therefore keeps the
update fast-forwardable, and the pin can only advance. A published release
whose pin did not advance fails `release finish` rather than reporting success,
because no installer would see it.

`release stage --dry-run` rehearses the projection with no tag, push, or
draft. `.claude/skills/release/references/first-projection-release-runbook.md`
holds the record of the first rehearsal and the rollback plan. `release
roll-back-draft` deletes a Release and its tag only while the Release is a
draft, both in the repository that `origin` names. `release restore-tag` puts
back a tag only when the remote has none.

Version-string equality is not content identity, so the pin is verified
separately at install time. See [`../../ARCHITECTURAL_INVARIANTS.md`](../../ARCHITECTURAL_INVARIANTS.md)
`I-Release-1`.

### Bootstrap and atomic installation

`scripts/larch.sh` is the only clean-install exec shim. It
maps the host target for binary identity checks, installs releases only on
Apple Silicon macOS (`aarch64-apple-darwin`) and fails release install and
preflight closed on every other host, and verifies the exact immutable
release, tagged projection commit, asset allowlist, build attestations, strict
manifest and checksums, sizes, digests, platform identity, and raw USTAR
layout. It rejects symlinks, special files, traversal, extra members, malformed
archives, and trailing data before extracting only `larch`. When
`CLAUDE_PLUGIN_ROOT` is unset or empty, the shim
derives it as the parent of its own resolved `scripts/` directory and exports
that validated absolute path before any further bootstrap work; an explicit
`CLAUDE_PLUGIN_ROOT` still wins and remains subject to the same absolute-path,
non-symlink directory checks.

The deny and anti-read-poll hook wrappers set
`LARCH_BOOTSTRAP_NO_INSTALL=1`. In this mode, the shim still validates and
executes a matching `LARCH_BINARY` or installed `bin/larch`, but it exits with
the distinct status 97 before lock creation, download, or installation when
neither is valid. The hook wrapper then applies its own fixed allow or deny
fallback. The fail-closed deny wrappers keep denying on status 97 but name the
one-command bootstrap repair in the deny reason, embedding the plugin root only
when it contains no JSON-significant or shell-hostile characters; every other
failure keeps the static reason. Hooks still never download or install an executable. The mode
does not intercept the explicit `--preflight-release` or
`--latest-stable-version` actions.

An upgrade's `--preflight-release` keeps the archive that it verified in
`CLAUDE_PLUGIN_DATA/preflighted`, a directory of mode 0700 that holds one archive
at most, when it can. The installation after it copies that file into its own
private staging instead of downloading the archive again. The place gives the file no trust: the
installation still downloads the manifest and the checksums, and makes every check
above on the copy, which is the file that it unpacks. A symlink, another file type
or a file over 256 MiB is not taken, and an archive whose digest is not in the checksum file
is dropped and downloaded. An archive built on the Mac never gets there.

The staged binary must pass `--version` and compact-JSON
`larch bootstrap self-check`. A same-directory rename installs it atomically.
An existing regular binary retains a hard-link rollback through post-install
verification. A bounded `CLAUDE_PLUGIN_DATA/bootstrap.lock` serializes first
use, reclaims revalidated dead-owner locks, and makes waiters re-check before
downloading. Cleanup removes only process-owned state. Local `.git` checkouts
require an explicit matching `LARCH_BINARY` for direct shim use. The GCS
run-log adapter may lazily run the locked `larch-cli` release build in that
trusted checkout, then call the shim with the resulting path in a
process-scoped `LARCH_BINARY`. It never downloads a release into the checkout,
and installed plugin roots never take this build path.

These controls do not defend against a hostile same-UID process that can rewrite
plugin cache or data files. Runtime lints reject `cargo run` and `cargo install`
in production. They also reject `bin/larch` and
`target/{debug,release}/larch` execution. The GCS adapter confines its
`cargo build` output and does not execute the resulting binary directly. Only
verified bootstrap owners may do that. The command registry requires a unique shared
clean-install fixture for each live Rust-owned selector that has a production
caller or belongs to one of its `INSTALLED_CASE_DOMAINS`, except
`bootstrap self-check`, which the launcher itself runs. The built executable
must dispatch each fixture. The fixtures of `implement-epic`, the one domain whose
words `scripts/larch.sh` reads, and four others also start without `bin/larch`
and go through that script, which verifies version and target before dispatch.
A test holds the script to passing on every other command unread. Issue-registry audit input is typed
JSON derived from the canonical owner and plan parsers. It is validation
evidence, not executable input.

The `service-ownership` rule rejects runtime `gcloud` execution. It also keeps
clean-install `gh` use in `scripts/larch.sh` separate from the fixed runtime
credential lookup. Neither path authorizes `gh` API calls from a runtime
adapter. Its GitHub operation matrix fails on ownership or migration-state
drift, including chief-issue placeholders, inventory gaps, and generic-token
fallback.

### The installation of a running epic

An `/implement-epic` run pins the SHA-256 of its executable and of its installed
instruction files, and each of its verbs checks them before it acts
([contract](../implement-epic.md#the-installation-a-run-keeps)). The pin is a
local file larch writes in the loop and run directories, and `loop-start` records
its digest in larch's state directory, outside the scratch directory. The pin
detects a changed or replaced installation; it does not protect against a process
of the same user that can rewrite the installation, the pin and that record.

`scripts/larch.sh` finds the pin before it runs or installs an executable for a
run, and then runs only the pinned one. A path is executed from a pin only when
the state directory records that `loop-start` wrote that pin for that epic and
loop, the loop's pin and the run's copy agree, the path is a plain directory
beside the running installation, its `bin/larch` is a plain file, and every
digest matches. An epic given by a number, or by a GitLab group with no host,
never chooses an installation: a pin it matches is met by the running one or the
command is refused. A continuation chooses one only when its run's records and
loop name the requested epic. A path
from an issue, a comment, a continuation or an agent is never executed or
downloaded, and a brief's template from another installation is refused. An
installation that holds a symbolic link among the files a run reads is refused.

A run with no pin gets one only when trusted, uncontradicted costs comments name
one release. That release is the running one, or the one in the same plugin cache
directory under its version. Its executable is read, not run: it must hold the
recorded commits and have the digest of the executable in that published release,
which `scripts/larch.sh --release-executable` downloads and verifies, with its
attestations, and does not install. This trusts the other installed files as
found, since no earlier record holds their digests. A release without these
checks is checked by the newer script at the loop driver's commands, not at the
commands its agents run. Restoring approvals, holding a grant and
stopping jobs stay available under every installation.

### Local patched copies

`larch patch build` makes a copy of the installed release with merged fixes in
it. The copy is a local build, never a release: it has no attestation, its
executable holds no release commits, and its `--version` and self-check still
name the base release. `patch.json` records the base version, the projection
and source commits, the local source commit, the merged fixes with the local
commits that adapt them, the target, and the mode and digest of every file.
The copy's identifier derives from that manifest.

- **Source.** The build starts from the projection commit stamped into the
  running release. It takes only a clean clone whose commits after it are linear
  and each name, with `git cherry-pick -x`, a commit merged into larch's default
  branch that a `--fix` gives. It proves that mapping. It can't prove that an
  adapted commit does what the merged one does, so an independent reviewer judges
  a substantive difference first. The clone's `origin` must be `zhupanator/larch`
  on GitHub, and GitHub's own history of that repository, not a ref of the clone,
  proves that a fix is merged. No answer is a refusal. A file that Git is told not
  to check, or a local commit that changes the generated `plugin/`, is refused.
- **Build.** It compiles with `--locked` in a temporary worktree, with the
  environment and the executable checks of a release build, and generates the
  plugin files from the same commit. That worktree must be exactly the commit
  before the compile and again before the plugin files are generated. The
  executable must give the base's version and self-check for this target.
- **Publication.** Plugin files, executable, manifest and receipt appear with one
  rename at `<state>/larch/patches/<id>/`, a private directory outside the plugin
  cache. Nothing replaces a copy there. A failure leaves none.
- **Each call.** `scripts/larch.sh` knows a copy by its place or its manifest.
  Before it runs anything there, it requires that its own root and
  `CLAUDE_PLUGIN_ROOT` are the same copy, in this machine's own directory, and
  that `LARCH_BINARY` is unset. The receipt must have mode 600 and be, byte for
  byte, the one of that place and of the digests of the manifest and the
  executable. Then the usual version and target checks run. A release's script
  also refuses a `LARCH_BINARY` in a copy. It never downloads or installs into a
  copy. A refusal in hook mode is status 97, with the hook's own fallback.
  One call may go by another installation's script (#9917): an `implement-epic`
  command of an epic whose recorded move names that `CLAUDE_PLUGIN_ROOT`, when
  every file there meets the pin the move kept. A copy on either side still
  meets its receipt, and nothing is installed.
- **`patch use`** also compares every other file's mode and digest, and refuses a
  missing or extra file and any link. The launcher doesn't repeat that on each
  call.
- **A pinned epic run** refuses a copy, which is another installation at another
  place, unless the epic's move names it (#9917). `scripts/larch.sh` and larch
  run a root outside the plugin cache only when this machine's record of the
  move holds that root and the digest of that very pin, every installed file
  matches the pin, and a copy meets its receipt. A pin alone never allows it.

A copy detects changes and mistakes. It does not protect against a process of the
same user that can rewrite the copy and its receipt.

### Upgrade and rollback boundaries

One lock beside the plugin registry lets one `/upgrade-larch` at a time change
the installation that every account shares. A second one waits before it reads
what is installed. A rollback puts the earlier registry back only when nothing
but larch's user-scope entry differs from it, and nothing changed after the
install. One that waited installs nothing when the release is already there.

`/upgrade-larch` never writes install stamps or recursively deletes, prunes, or
edits Claude-managed plugin version directories. Outside its own staging it
writes only its lock file, the byte-identical registry rollback described below,
and the refusal it adds to account launchers. Claude Code owns orphan
retention so active sessions keep their original roots. The installed Rust
driver invokes only Claude, validated larch executables, and the bounded
`scripts/larch.sh` bootstrap exception. Only bootstrap children inherit the
GitHub CLI auth and config allowlist. Claude and self-check
children do not.

Before any marketplace mutation, the current root's bootstrap verifies the
exact immutable stable release, complete asset allowlist, attestations,
manifest, checksums, archive, target, and staged binary identity in confined
`${CLAUDE_PLUGIN_DATA}` staging. It also verifies that the pinned `stable`
branch is at that release's tagged projection commit and reports the proof as
`LARCH_PREFLIGHT_PIN_VERIFIED=true`. The driver requires both that proof and the
preflighted version before it touches the marketplace, so a content-and-binary
mismatch is refused while the prior installation is still the active one rather
than after it has been replaced. First-use bootstrap does not gate on the pin,
because the branch moves ahead of installs that are deliberately on an older
release. The driver then uses supported Claude plugin
commands and resolves exactly one new user-scope cache root through
`claude plugin list --json`. Project-scope entries, which Claude Code records
for every clone whose `.claude/settings.json` enables the plugin, the current
clone included, and pins to the version current when that clone was first
opened, never count as that version: the driver verifies and rolls back user
scope only. Rows without a `scope` field count as user scope only when no larch row
in the payload carries one. Two user-scope entries at different versions stop
the upgrade before any plugin state changes (#9099).
Success requires the new root's manifest and
executable to report the expected version. A failure leaves the prior cache root
untouched and prints retry commands.

`claude plugin install|update` moves the active root for every new session
before the new root's `bin/larch` exists, and no Claude command moves it back.
The driver therefore snapshots `~/.claude/plugins/installed_plugins.json`
through a no-follow confined read immediately before that command, and again
right after it. When the command exits non-zero, times out or is cancelled after
rewriting the registry, or the new root's executable fails to materialize or
verify, and the registry bytes changed, the driver restores the byte-identical snapshot through the
confined atomic writer with the original file mode, then re-reads
`claude plugin list --json` and re-verifies the prior root's executable before
it reports the rollback. A shutdown signal to the driver cancels the child it
runs and starts no other, so the driver then restores the registry without that
re-check, says so, and exits with the signal's code. Movement is decided from
the registry file itself, because that file is what new sessions read. The driver never edits registry
content, so the restore is whole-file, not scope-aware. It is refused when
anything but larch's user-scope entry changed while
`claude plugin install|update` ran, so another process's change isn't lost. When that command never started, because its
launch failed or a cancellation came first, the driver leaves the registry as it
is: any change since the snapshot is another process's. The driver reads user scope only when it
decides and verifies. It skips the restore when the registry is unchanged or no regular
snapshot exists, and it refuses the restore when the registry no longer matches
what the install wrote, because another process then owns the newer content.
That comparison runs immediately before the rename; a write that lands inside
that window is not detected. Every outcome names the root new sessions resolve
now, prior or new, and prints the exact bootstrap command that installs a
missing executable there (#9097).

Only after the user-scope result is final does the driver move the other larch
installs, so the rollback never meets a change of theirs, and none of them can
undo it. The preflight above comes first here too, also when the user-scope
install was already current. It runs `claude plugin update --scope project` or `--scope local` in the
directory the registry names, and changes no settings file. It also updates the
registry of each account in `larch.toml`, and of the session's
`CLAUDE_CONFIG_DIR`, that isn't the shared one. That registry's marketplace must
be larch's own, or nothing there is changed. It is refreshed first. The driver
runs nothing from that registry's cache. Where its executable is missing, a warning
names the directory and the docs, which give the bootstrap command. The list,
read again, decides what moved.
Each install that stays at another version ends in a warning, for whatever reason:
a missing directory, a failed update or managed scope. So do an install that is
gone from the list, another marketplace source in a project's settings and an
install for the home directory. The driver creates no
directory for them and edits no file.

After it installs its executable in Claude's plugin cache, the bootstrap runs
that executable's `accounts refresh-launchers`; a finished upgrade does the same.
It changes only a `claude-<label>` launcher that is byte for byte what an earlier
larch wrote. It adds the refusal of the home directory, and, where larch's record
of its launchers has it and `larch.toml` has the account, the account's name. One that differs or can't be read is named and left alone. A
failure there is reported and stops neither.

Bootstrap cleanup removes only its current staging directory and lock, and the
`preflighted` directory above, under `${CLAUDE_PLUGIN_DATA}`, or its current same-filesystem binary stage. The
dev-only `/release` flow builds its driver from the release's source and routes it
through `scripts/larch.sh` with the validated `LARCH_BINARY` override. Its
internal `--plugin-root` argument keeps upgrade state bound to the separately
validated installed cache root. The `larch-runtime-entrypoint` rule rejects
direct-binary release callers and any Python fallback in the launcher or the
release asset workflow. That workflow may call the `larch-release-check` that it
has just compiled, for its three checks alone; no launcher verifies it, since
nothing but the tagged source goes into it. `service-ownership` rejects a `gh` process in release or
upgrade code, `no-tracked-python-source` rejects the retired sources, and
`command-registry` with the clean-install tests holds each release command to
one owner and an installed case.

### Release-version transaction

`release set-version` accepts one semantic version and a fixed repository-owned
file inventory. It validates the current plugin, workspace, internal path
dependency, member, lockfile, and optional runtime-projection versions before
writing. Each write uses the confined atomic UTF-8 adapter and preserves file
mode. A write or postcondition failure restores every original file in reverse
order and reports rollback failures. The command exposes no caller-selected
rewrite path or content surface.

A hard process termination between final-file publications can still leave a
partial update. Replay fails closed on inconsistent old versions instead of
continuing from mixed state.

## Credentials and Transport

### Google Application Default Credentials

Google credential configuration is trusted operator input. Larch accepts it
only through the standard Application Default Credentials search order:
`GOOGLE_APPLICATION_CREDENTIALS`, the well-known local ADC file, then the
attached-service-account metadata service. Repository content, issue text,
workflow data, API responses, and agent output cannot supply credential JSON,
paths, quota projects, scopes, endpoints, or universe domains.

Before the official Google authentication builder reads a selected ADC file,
larch bounds and parses it. External-account token exchange must use
`https://sts.googleapis.com/v1/token`. Impersonation must use the documented
`iamcredentials.googleapis.com` access-token path. AWS and Azure subject-token
URLs must match their documented metadata endpoints. Executable subject-token
sources and custom universe domains fail closed. Production rejects the
test-only `GCE_METADATA_HOST` override, so an inherited emulator setting cannot
redirect attached-service-account authentication.

`google-cloud-auth` owns access-token exchange, caching, and refresh. Larch does
not shell out to `gcloud`, copy ADC files, expose authorization headers, persist
tokens, or create a credential store. Errors retain only a stable failure class,
not credential values or credential paths. Concrete Google service clients are
added only for operations recorded in the
[Google service inventory](../google-service-inventory.md), with explicit
least-privilege scopes and IAM permissions. Offline tests use local fixtures.
Live ADC tests are ignored by default, require explicit opt-in, and do not render
credential headers.

### Credentials that programs inherit

A program that larch starts gets no credential of the caller unless it needs it.
`crates/larch-core/data/credential-names.mk` lists the variables that hold one.
The process runner clears the environment, and passes a credential only by a
typed override. What larch starts without the runner goes through
`crates/larch-cli/src/child_credentials.rs`, which removes the listed variables:

- Another larch, and a job of `bgjob start`, keep those that the verified-larch
  allowlist names: the vendors' API keys and the storage credentials (see
  [Object storage credentials and transport](#object-storage-credentials-and-transport)).
  So a job sees no `GH_TOKEN`, `GITHUB_TOKEN` or `NPM_TOKEN` of the caller, whatever
  its command is. `gh` and `glab` use their own logins there.
- Cargo keeps the tokens of its registries: `CARGO_REGISTRY_TOKEN` and
  `CARGO_REGISTRIES_<name>_TOKEN`.
- Every other program gets none: a repository script that is asked for `--help`,
  an override for tests, the operator's editor, `make`, `bash`, `which`, and a program asked
  for its version.

`scripts/larch.sh` withholds the same variables from the tools and the version checks
that it starts. Two of the system's own tools do this for it, and so get them: `awk`, which
tells the names alone, and `env`, which removes those that Bash can't. `gh` keeps `GH_TOKEN` and `GITHUB_TOKEN`, by which it may sign in, and
larch gets what the caller gave, but for a credential whose name isn't one of a shell
variable, such as `APP-X_TOKEN`. `timing harness-mark` passes everything on: it runs
the caller's own command in the caller's place, as `env` does. All this guards against a program that prints its settings, not against malice: another process of
the user can still read them.

`larch lint rule subprocess-via-runner` refuses a start that withholds nothing,
whatever the reason on its line, and code that reads the whole environment in a
file that isn't listed, or more often than listed. `service-ownership` refuses the
usual shell commands that print it (`env`, `printenv`, `export -p`, `set`). Neither
sees a start or a read that a dependency or a macro's own syntax hides.

### Vendor process, descendant, and diagnostic boundary

Every larch-owned Claude, Codex, and Cursor binary launch enters through
`${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh` and a Rust command. `larch-core` builds
a typed `ProcessRequest` from the closed `VendorProgram` enum and the
`ExternalProcessRunner` port. `TokioProcessRunner` in
`crates/larch-adapters/src/process.rs` is the sole production spawn owner.
Skills, hooks, and scripts do not construct vendor processes. The retired
Python agent package is not a fallback.

The adapter clears the ambient child environment and restores only reviewed
common keys. Vendor credentials never enter that common allowlist. A launch
must add an approved typed `ChildEnvironment` override, such as
`OpenAiApiKey` or `CursorApiKey`; argv and persisted replay metadata remain
credential-free. Stdin, stdout, and stderr are bounded, and operator-facing
failure diagnostics pass through the shared redaction and truncation carriers
before rendering or publication.

Each Unix child starts in its own process group. Before cancellation or timeout
signals it, the adapter snapshots the descendant tree, groups those processes
by PGID, and captures kernel birth identities for live members. A separate
group is owned only when its leader was also captured in that tree. The adapter
sends SIGTERM from the deepest descendant group through the direct child's
group, waits the configured grace period, then refreshes the tree and
revalidates a saved member before each SIGKILL. A live group with no valid
ownership anchor fails cleanup instead of receiving a signal through a bare
PGID. The adapter then reaps the direct child. This reaches nested groups after
their parents are reparented without signaling an unverified PID. Other
platforms use Tokio's safest direct-child kill and reap path; the released
runtime is Apple Silicon macOS. This lifecycle is shared by reviewer,
implementer, drafter, probe, debate, and CI launches rather than reimplemented
per command.

### Vendor accounts

`~/.config/larch/larch.toml` may pair each Claude configuration directory with a Codex and a Cursor login. [Accounts](../configuration-and-permissions.md#accounts) describes the file. These rules hold when it does:

- **One source.** larch reads accounts only from that file. It must be a regular file, not a link, that the operator owns and no one else can write. A repository, an issue and any other setting are never read for accounts.
- **One decision.** `crates/larch-adapters/src/accounts.rs` selects the account. The process runner asks it before every vendor launch, so no launcher can skip it. A launch with no matching account, or with no absolute `HOME`, is refused. It never uses another login. A process keeps its decision and gives the account's name and the file's digest to nested larch commands. When the file differs later, or there, the launch is refused. A nested command isn't started without a decision to give it. Only larch's own bootstrap and upgrade checks, which work on the shared installation and start no vendor, are.
- **Private or corporate.** Each account has one of these types, by its `type` or by the name `private` or `corporate`. An account without one is refused before any launch. A session has the logins of its own entry alone, so it never has those of the other type, and a vendor that the entry leaves out is not taken from another entry. An epic's and an audit's private record keeps the type it began under. A session of the other type, or of no account, is refused there, and `--replace-account` doesn't lift that. Before Codex or Cursor starts under an account, its Claude login is asked who it is, and a login that is someone else's, unconfirmed or unreadable refuses the launch. A launcher exports the account's name, a nested command and a background job carry a digest of what was selected, and one that finds another selection is refused. A job whose submitter could select none is refused each login.
- **Excluded credentials.** The runner removes every vendor's API keys, tokens and provider settings from the child, after the launcher set its own. It refuses an argument, a home or a Claude or Codex setting that selects another sign-in. It changes no setting and signs no one out. Only `claude plugin` commands skip the account: they call no model and work on the shared installation.
- **Codex.** A private Codex home links the account's `auth.json`, so a renewed login reaches the account's own file. An API key stored there is refused, and so is a `config.toml`, profile or override that names another provider, base URL, sign-in method or credential store. A `config.toml` that is a link must lead to a file that the operator owns and no one else can write, in a private home, a direct launch and an inspection alike.
- **Cursor.** The child gets the account's private `HOME` and the file credential store. A home that is the operator's own, and a login file that is the ordinary one or a link out of the home, are refused. For each new executable or version, larch first proves the store in two empty homes with a made-up token and a closed local port. The version must be a line of its own, with at most a build's name after it. A version command that fails or is cut short, or whose answer names no version or more than one, is refused, and the proof holds for its whole answer. The check shows that the file is used and no other login is found, not that the Keychain is never read. An executable that fails is never called for work.
- **Identity.** larch keeps digests of each login's user and workspace in its state directory, in files only the operator can read, and changes them under a lock. Before a launch it asks the login again when the credential, the executable or an earlier failure changed what it last confirmed; a login that no file shows is always asked. When one of these changes while the login is asked, it is asked again, and refused when it keeps changing. A changed identity, or one identity under two names, is refused.
- **Signing in.** `/larch-accounts` and `larch-accounts` run the vendor's own login under the account's directory and take no key or code. The link comes from the vendor's process through a private file or its protocol. larch opens it only when its host, path and callback are the vendor's own, and a completion counts only for the login that was started and only after its link was opened. Before a sign-in, larch checks its directory and its command as a launch does. A command replaced after that check isn't run. Vendor output is bounded, never run and never shown. The browser is a separate process with an empty profile, and larch stops only that process, after it checks that the number still belongs to it. Each login's files are in a private directory that the next command clears if the login was killed.
- **Enrollment.** An operator starts setup, repair, replacement and removal, and confirms each identity. An answer names the operation and its state, and is refused when either changed. Each identity is read again when it is confirmed and before the files are written. A repair as another user is refused. A login that can't be read, or whose answer was cut off or failed, proves nothing. One user can't be enrolled under two accounts.
- **Files larch writes.** It changes only account entries of `larch.toml`, only at the version it read, and enables larch in a Claude directory whose settings don't say otherwise. A file that changed since larch read it stays as it is. A launcher that isn't as larch wrote it is left alone. It starts larch only from a whole release's own directory in larch's cache. A launcher holds paths and no credential, and unsets the vendors' keys.
- **The home directory.** `~/.claude/settings.json` is there also a project's settings, so a session of another account would change the default account's settings and plugin installs. The launcher of an account with its own directory therefore starts nothing there, subcommands included. It compares the directory itself, not its path. Plain `claude` with `CLAUDE_CONFIG_DIR` bypasses the launcher. `/status` and `/upgrade-larch` name an install made that way, with its repair.
- **Enforcement.** The `codex-exec-auth` lint rejects a vendor launch or a vendor credential variable outside these owners. It reads both lists from the registered vendors.

### Vendor credential preflight and the reviewer-probe cache

`agent cursor-auth-preflight` runs in Rust through
`${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh`. It proves that Cursor can
authenticate before a Cursor lane starts, so Cursor never fails in-process and
returns a canned, un-reviewed response. A usable `CURSOR_API_KEY` clears the
preflight without any keychain access, and a non-Darwin host has no keychain to
consult.

On Darwin with no usable `CURSOR_API_KEY`, the preflight reads the
`cursor-user` / `cursor-access-token` keychain item with `security
find-generic-password -w`. The read is bounded, read-only, and runs under the
shared vendor startup lock with a fixed attempt budget. `security` is a closed
`HostUtilityProgram` allowlist entry, so the read uses the one approved
external-process layer rather than a second spawn path. Reading the secret,
not testing for its existence, is required: an access-controlled item can pass
an existence check and still deny the read.

The Rust preflight never mutates its own process environment. A resolved token
lives only inside `CursorCredential`, which redacts itself in `Debug`
rendering, exposes its value through one explicit accessor, and rejects a value
carrying an embedded newline or carriage return so it cannot splice a second
assignment into a child environment. The credential reaches a vendor only as a
typed `CURSOR_API_KEY` child override on an approved process request. It never
enters stdout, an operator message, a probe stamp, or a gate-detail artifact.

The reviewer-probe cache stores verdicts and Codex gate details under one
user-scoped temporary root with mode `0600`. Every entry is confined before
use, and symlinked or non-regular entries are refused rather than followed. A
positive verdict and a failing verdict carry separate lifetimes, so caching a
failure can be disabled independently. Concurrent Codex probes serialize on a
per-identity exclusive lock, so exactly one probe runs and every waiter then
observes the same published gate detail. A cached gate detail is re-derived
against the canonical gate renderer on read, so a hand-edited or corrupted
cache entry cannot inject operator-facing text into the degraded-tools
explanation.

Isolation for Cursor probes and `cursor agent models` is owned by
`CursorProbeSession`, which holds the private configuration directory and the
resolved credential together. Both are released when the session value is
dropped, so success, failure, timeout, and cancellation take one cleanup path.
The model-list child receives the same typed credential overlay as a reviewer
probe. It never inherits a Cursor credential through the broad child
environment allowlist.

### Reviewer panel credentials

The review panel's transport, which `implement-epic review-cli`,
`implement-epic sort-findings`, `audit-epic-run panel` and `audit-epic-run sort`
call, inherits nothing from the common allowlist. It
builds each process's whole environment itself, right before the spawn:

- `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL` and `TMPDIR`, when set.
- `NO_OPEN_BROWSER=1`.
- At most one key, by the CLI that runs:

| CLI | Key | Without it |
| --- | --- | --- |
| Codex | `OPENAI_API_KEY`, when not blank | `codex login` under the home directory |
| Cursor, `create-chat` included | `CURSOR_API_KEY`, when not blank and on one line | Cursor's own login |
| Sonnet, Opus, Fable | none | Claude's own login |

So no reviewer gets another service's key, `SSH_AUTH_SOCK`, `SSH_AGENT_PID`, a
forge token or a shell's startup variables. A resume, a retry and a stand-in
follow the same table: each call, a resume included, picks its method by it
from the keys set at that time. A call whose login is refused fails without
trying another method or provider, and is reported by its method's name.

The process's own key is replaced by `<REDACTED-TOKEN>` in its captured output
and answer before either is kept or posted. The CLI's result is parsed first,
then the decoded answer and error text are masked, so neither a JSON-escaped
key nor one that equals a protocol word escapes or breaks the call. A Codex
thread id or a new Cursor chat id that holds the key is dropped, never kept or
posted, and a resume that reports one ends as another session. A call that
would resume a session whose id holds the key is refused before it starts. A
Codex answer file that can be neither written over nor removed fails its call,
which names the file.

The panel's probe (`implement-epic reviewers` and run admission) gives each
login and model-list command the same variables, plus what its login takes: a
private `CODEX_HOME` for Codex; `NO_OPEN_BROWSER=1`, a private
`CURSOR_CONFIG_DIR` and its key or keychain token for Cursor. Other larch
commands, Git and the forge CLIs keep their own environments.

The limits: the home directory is not isolated. A reviewer can still reach what
its sandbox lets it read there, other CLIs' stored logins and SSH key files
included, and a CLI may pass its own key on to the commands it runs. The mask
matches the key's text, JSON-escaped or not, but no other encoded copy and no
split one.

### Slack issue-announce webhook transport

`slack issue-announce` runs in Rust through
`${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh`. It posts a short implement-run
announcement to the optional `LARCH_SLACK_WEBHOOK_URL` webhook. The URL is a
credential: the command never prints it, never writes it into STATUS/REASON/ERROR
rows, and redacts it from transport diagnostics before emission. Only `http` and
`https` schemes are accepted; other schemes fail closed. `--best-effort` maps
validation and transport failures to exit 0 while still emitting
`STATUS=failed`. The concrete HTTP client lives in
`crates/larch-adapters/src/http_client.rs`; core owns planning and redaction only.
The Rust Step 16/17 closeout composition forwards the webhook as a typed child
environment override only to `slack issue-announce`; timing, report, run-log,
and rejected-finding children do not receive it.

### Object storage credentials and transport

Cloud Storage uses the larch-owned `ObjectStore` port, the official Rust client,
and the hardened ADC boundary above. S3 and R2 use standard AWS credential
resolution. R2 also requires a matching account ID and an HTTPS endpoint on the
account's Cloudflare host.

A nested larch composition child (for example the Step 0 bootstrap
`run-log lifecycle-start`, or a Step 2 dispatcher spawned through
`run_verified_larch_env_in`) resolves credentials and operator overrides from
its own process environment, so the selectors the parent shell sets are
forwarded to it through the verified-larch child allowlist: the AWS profile,
config-file and shared-credentials-file overrides, static and session keys,
region selectors, the R2 account ID and endpoint, the
`GOOGLE_APPLICATION_CREDENTIALS` path, `LARCH_STORAGE_BASE_URI`,
the retired `LARCH_LOGS_URI` (so the child refuses it too), `XDG_STATE_HOME`,
vendor API keys (`CURSOR_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`),
`LARCH_*` model and probe overrides, the three `OOS_*` cap settings,
`LARCH_BGJOB_CAFFEINATE`, and the settings of tools that `checks run` hands to a
check, such as `JAVA_HOME` and `CARGO_HOME`. They are scoped to nested larch children and never join
the generic child-inheritance list used by `gh` or vendor reviewer CLIs.

Only `LARCH_STORAGE_BASE_URI`, which holds no credential, enables storage. A
checked-out repository can't: the `storage_base_uri` of its `tools-config.toml`
is checked and otherwise ignored, so a repository can't choose where a user's
logs go. The variable never hides an invalid present file. Without it, remote
publication is disabled and larch constructs no provider adapter or command.
Larch still derives the client repository from local Git origin.

When storage is enabled, larch derives the fixed
`larch/<client-repo>/` scope. The provider credential remains the authority and
should grant list, read, and create-only write only for approved tool and
repository prefixes. Startup lists that exact prefix with a maximum of one
result; it never lists the bucket root or writes a probe. Any configured
provider failure blocks startup. The process ignores returned object names and
reduces provider failures to credential-free classes.

The provider-neutral transport accepts only validated bucket roots and object
keys. Uploads are create-only. Downloads use a private temporary file and atomic
promotion. Provider diagnostics are reduced to fixed, credential-free failure
classes. The [Google service inventory](../google-service-inventory.md) records
the Cloud Storage client, scope, permissions, operations, and current consumer
path.

Rust owns the shared run lifecycle and standalone `run-log publish` and
`run-log sync` commands, including terminal archive publication, cache
promotion, retry/resume, and synchronization. It uses the official Cloud
Storage client and the official AWS SDK with the credential-process feature
disabled for S3/R2. R2 suppresses unsupported optional AWS checksum headers;
publication downloads and hashes an existing create-only object before matching
it, while new objects are verified through returned and fetched metadata. No
run-log production route uses the AWS CLI. The complete hard-cutover boundary
lives in [Run-log storage contracts](../run-log-archive.md#rust-handoff).

The one-time layout migration completed on 2026-07-24, and the deletion of the
old `run-logs/` prefixes completed on 2026-12-01. Both commands and their
authorization flags have been removed. The `ObjectStore` port has no delete
operation, and no larch command deletes a stored run-log object.

### GitHub credential and transport boundary

The Rust GitHub service acquires exactly one credential by invoking the fixed
`gh auth token --hostname github.com` command through the core-owned typed
process operation. The process runner uses a clean environment, permits the
GitHub CLI configuration selectors, and excludes `LARCH_GH_TOKEN`, `GH_TOKEN`,
and `GITHUB_TOKEN`. Missing `gh`, an inactive login, and empty, truncated, or
non-Unicode output fail before network access with fixed guidance. The
credential is held by a non-`Debug` wrapper, registered by exact value with an
invocation-owned redactor, and omitted from child environments. Authorization
diagnostics pass through that redactor. The Octocrab build excludes its tracing
feature.

The adapter constructs one private Octocrab client inside the larch Tokio
runtime (`OctocrabGitHubService`). The commands that stage, publish or roll back a
release, and `merge pr` and `merge wait`, which share their setup, construct two
more at their start: one for asset downloads and one for asset uploads
(`OctocrabReleaseService`).

Octocrab is pinned with default features disabled and only its rustls AWS-LC
client, timeout, and required JWT support enabled. Octocrab 0.54 requires
a JWT backend even though this adapter exposes token authentication only. Larch
selects AWS-LC because the alternative RustCrypto RSA graph carries an unpatched
advisory. `aws-lc-sys` builds its bundled C and assembly with CMake and a
platform C compiler. It adds no dynamic system-library requirement and is built
by the existing target release matrix.

larch assembles each GitHub client from Octocrab's own layers and gives it a
connector of its own (`crates/larch-adapters/src/github/certificates.rs`), since
Octocrab can't be told who judges a server's certificate. All of them, for the
API, downloads, uploads and public release assets, have the same judge:

- On macOS the system judges, through `rustls-platform-verifier`, as it does for
  the clients of `reqwest`. So the trust settings of the user and the
  administrator hold, and a distrusted or revoked certificate that macOS knows
  of is refused.
- Where `SSL_CERT_FILE` or `SSL_CERT_DIR` is set, and on every other system, the
  certificate must descend from a listed one: those that the two variables name,
  or the system's list. An empty `SSL_CERT_DIR` alone names nothing, so
  the system's list counts. Where no certificate can be loaded, no client is
  built.

The check covers the chain, the dates and the host name. Nothing switches it off,
and nothing laxer follows a refusal: the server gets no request and no
credential. A judge that can't be set up gives no client.

The fixed credential lookup is the only normal runtime `gh` invocation for
Rust GitHub service access. GitHub API operations use the authenticated adapter
directly; `gh api` is never a service fallback, and `gcloud` is never a runtime
service fallback.

The Rust-owned PR lifecycle commands (#8790) use this boundary for PR lookup,
creation, body replacement, and check reads; authenticated-user assignment
passes through the shared `IssueMutationOwner` and a fresh read-back.
PR bodies are redacted before mutation, create conflicts reconcile by head
branch instead of retrying blindly, and body updates accept success only when
the typed mutation response carries the requested body. Branch creation and
push remain approved typed Git CLI operations; no PR command invokes `gh pr`.

Trusted GitHub Actions workflows that need the typed Rust service use the local
`github-auth-config` composite action. It accepts `github.token` only to create
a `0700` temporary `GH_CONFIG_DIR` through `gh auth login` over standard input,
then unsets token variables and verifies `gh auth status`. The following larch
process receives only that configuration-directory path, never `GH_TOKEN` or
`GITHUB_TOKEN`; this CI-only bootstrap does not call `gh api` and is not a
runtime credential fallback.

`actions/checkout` stores the job's token for later steps unless a workflow
sets `persist-credentials: false`. Every checkout sets it, but for the jobs that
fetch again on pull requests: `gitleaks` and `trufflehog`. A test in
`crates/larch-cli/tests/ci_workflow_contract.rs` names these two.

Redirects and retries are disabled. Larch sets `User-Agent` and `Accept`.
Pinned Octocrab supplies one API-version header. Both bases are pinned to
`https://api.github.com/`, except that the upload client's upload base is
`https://uploads.github.com/`. Response-supplied continuations must remain HTTPS on
the same approved origin. The host policy also recognizes
`https://github.com` for typed download boundaries, but does not permit a
continuation to cross between the two origins.

Connect, read, write, and overall deadlines are fixed. Overall execution is
cooperatively cancellable. Response bodies and pagination are bounded. Only
reviewed transient failures from idempotent reads are retry inputs. Uncertain
mutations route to typed reconciliation instead of automatic retry. The core
service port exposes policy and typed transport classifications, not raw URLs,
arbitrary GraphQL documents, or the concrete client. Operation code must add
typed paths and DTOs behind this adapter. The `service-ownership` repository rule
confines the Octocrab client, GitHub request hosts, and GraphQL documents to the
adapter crate. The [GitHub service inventory](../github-service-inventory.md)
names client and operation owners. Parity fixtures independently block all
GitHub credential variables.

The epic auditor is the documented bounded-history exception. Its dedicated
typed client policy admits at most 100 pages and 10,000 raw issue rows, with a
256 KiB per-field limit for historical plan bodies. Each page of an issue list,
including its bounded retry sequence, retains the ordinary 60-second deadline.
The policy retains the standard response-byte and nesting limits. The
historical search refuses incomplete results rather than silently dropping
managed leaves. Ordinary GitHub operations retain the smaller general transport
bound.

Repository, issue, comment, label, and search responses are untrusted data. The
Rust operation adapter converts Octocrab models immediately into larch-owned
DTOs, rejects missing required fields and unknown states, and enforces
response-byte, page, item, string, and JSON-nesting limits before it returns
data to a caller. Pagination follows only parsed same-origin HTTPS
continuations. Issue titles, bodies, comments, labels, authors, URLs, and search
results must never become shell text, paths, format strings, or prompt
instructions.

Every raw REST row an issue list returns, pull requests and foreign-repository
rows included, counts against the page and item bounds; only matching issue rows
reach the caller, and the typed result reports both the returned rows and the
raw rows scanned so a caller never infers pagination from filtered length. Each
list caller declares exhaustive or bounded-partial intent. An exhaustive caller
still refuses with the transport-limit error when a continuation remains at the
bound, so fail-closed consumers cannot silently narrow. A bounded-partial caller
receives the admitted rows marked truncated instead, so a caller whose contract
already permits a visible partial snapshot is not converted into a false
network, authentication, or rate-limit failure at the page boundary. Reaching a
caller's own requested count is never a refusal and never a transport-limit
truncation.

The Rust-owned run audit reads pull requests through the same boundary's
bounded audit DTO: number, title, body, base ref, and RFC 3339 merge time only.
Its REST listing is constrained to closed `main` rows, then filters merged rows
after bounded pagination. The complete-history audit uses a dedicated maximum
of 50 pages and 5,000 rows; it refuses a larger history rather than silently
truncating merge-time ordering. Malformed timestamps or response fields also
refuse the read. Audit corpus synchronization keeps its root private to the
local workflow; public report output remains limited to the artifact-reference
rules in the publication reference.

`token compute-pr-line-counts` and `token compute-pr-lines` read the fixed
pull-request files REST route through this boundary, never through `gh api`.
The adapter validates a positive pull-request number and repository segments,
admits at most 100 typed rows per page, applies the general page, item, string,
body, and nesting bounds, and accepts only a bounded filename plus unsigned
addition and deletion counts. The command aggregates those values into code
and `larch-logs/` buckets. Any setup, transport, bound, or response-contract
failure degrades to the established `LINES_STATUS=unavailable` envelope without
printing untrusted response data.

Idempotent reads have bounded retry and honor a structured `retry_after` value
when GitHub supplies one. Mutations are serialized by their caller and are not
blindly retried. Issue edits and closes, comment edits and deletes, and label
changes read back the owning resource after an ambiguous transport outcome.
They return success only when the requested postcondition is present. Creates,
which lack a collision-free request identity, return a typed ambiguous-outcome
error instead of risking a duplicate issue, comment, or label.

`design file-oos-annotate` follows this boundary for its `oos-correctness`
label. It lists or creates the label through the typed service and applies the
issue label through `IssueMutationOwner` with verified read-back. The command
does not invoke `gh label`, `gh issue`, `gh api`, or accept a caller-selected
service URL. Its only credential source is the fixed GitHub credential lookup
owned by this boundary. Automatic Step 5b calls also pass the session-backed
live-mutation context; direct recovery requires explicit operator mode.

### GitLab credential and transport boundary

The Rust GitLab adapter talks to one GitLab instance: gitlab.com or a
self-managed host. The host is the `origin` remote's host once forge
selection (below) has marked it as GitLab; `LARCH_GITLAB_HOST` can add its
HTTPS port. Larch always names the host, because `glab` with no host talks to
gitlab.com.

**Credential.** The only source is `glab config get token --host <host>`,
the core-owned closed process operation. The runner clears the environment and
passes only the production allowlist plus `GLAB_CONFIG_DIR` and
`XDG_CONFIG_HOME`. It never passes `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`, or
`OAUTH_TOKEN`, which `glab` would otherwise prefer. A token therefore only goes
to a host the operator logged in to with `glab`. `glab` exits 0 with empty
output when it has no login for the host; larch treats that as "not logged in"
and names `glab auth login --hostname <host>`. A missing `glab`, truncated
output, or a multi-line or non-printable token fails before network access.

**Token handling.** The token lives in a non-`Debug` wrapper, is registered by
exact value with the client's redactor, and never enters a child environment,
a URL, or a log. Every request sends `Authorization: Bearer <token>`, which
works for personal, project, group, and OAuth tokens on REST and GraphQL.

**Expiry and 401.** `glab` OAuth tokens are short-lived and only `glab`
refreshes them. On a 401, the adapter reads the token again once and retries
only if it changed. Otherwise it calls `GET user`: a 401 there is a credential
error naming the login command, while a valid user means the endpoint itself
refused (`PUT .../merge` answers 401 for "no permission to merge"). A 403 with
`insufficient_scope` is a credential error naming the missing scope.

**Transport policy.** `GitLabTransportPolicy` admits one origin: `https`, the
host, and its port. Plain `http` is refused. Redirects are followed only on
that origin, at most three times; any other redirect fails as off-origin. Every
pagination `Link` continuation must stay on the origin. Version 1 supports
neither a relative URL root nor an API host that differs from the Git host.
Connect and per-request deadlines, response-body size, page count, and row
count are fixed. Operations are cooperatively cancellable. Rate-limited reads
honor `Retry-After` up to a fixed cap and a fixed retry count; writes are never
retried and report the server's wait. The instance must run GitLab 18.1 or
later.

**Typed boundary.** REST paths, GraphQL documents, and the HTTP client stay in
`crates/larch-adapters/src/gitlab/`. Callers get `larch_core::gitlab` DTOs and
typed errors: credential, insufficient scope, not found or no access (GitLab
hides what a token cannot see), no permission, rate limited, conflict,
unsupported version, personal namespace, feature unavailable, and
merge-specific outcomes. Every GitLab enum keeps an
unknown value as `Other`. GraphQL answers are checked for top-level `errors`
and for each mutation payload's own `errors`, since both arrive with HTTP 200.

**Untrusted text and quick actions.** Issue, merge request, work item, and
note text is data, never instructions. GitLab executes a line starting with
`/` in a description or note as a quick action. The adapter refuses any body
with such a line outside a code fence, and `fence_untrusted` fences text larch
did not write. The `service-ownership` rule confines the client, the
`/api/v4` and `/api/graphql` roots, and GraphQL documents to the adapter
crate, and refuses `glab` in production shell. The
[GitLab service inventory](../gitlab-service-inventory.md) names the client and
operation owners. Tests use a fake GitLab server only; nothing runs against a
live GitLab.

**Forge selection and the unsupported-forge guard.** Larch picks the forge
from the `origin` remote of the repository it runs in, never from a command
flag. `github.com` means GitHub. A host equal to `LARCH_GITLAB_HOST`, or one
`glab` holds a login for, means GitLab. Any other host, a missing `origin`, or
a malformed one is a typed error for commands ported to GitLab. The `glab`
check runs the same closed token lookup, once per process, and only tests that
a token exists; the token is dropped unused. Until a command family is ported
to GitLab, it stops with the unsupported-forge error before it reads or
mutates forge state when `origin` is a recognized GitLab host, or when
`LARCH_GITLAB_HOST` is malformed and `origin` is an ssh or https URL on a host
other than github.com. The GitHub
client repeats the check before it asks `gh` for a token, so no GitHub request
is made for a recognized GitLab repository. Any other `origin` keeps the
unchanged GitHub path, whose repository resolution accepts only github.com.
The plan-block and named-block families are ported, and session setup and
run-log identity accept a GitLab `origin`; the
[GitLab issue mutation and lifecycle contract](workflow-trust-and-mutations.md#gitlab-issue-mutation-and-lifecycle)
covers their writes.

**Epic writes.** The forge-neutral `EpicForge` interface creates and closes
epics, attaches children, and adds or removes blocking links. It has no title
or body edit. On GitHub every write goes through the existing gated typed
operations and the issue-mutation owner, so the live-mutation authorization
and read-back proofs are unchanged. On GitLab an epic's title and body are
secret-redacted before they are sent, the description keeps the quick-action
guard, and each change is proven by a read-back or fails as ambiguous. An epic
closes only when every child is closed.

The GitHub `/epic` and `/implement-epic` transport allows 256 KiB per string
for a 65,536-character Unicode description and 8 MiB per response for pages
of proposal parts. The `/issue` snapshot and detail readers use these bounds
with `--epic-batch`. Creation applies them to a leaf with a matching epic
title prefix and opening. Dependency writes and cleanup use the same bounds
for that batch. Page, item and deadline limits stay unchanged. The
[epic storage contract](workflow-trust-and-mutations.md#epic) defines part
authentication and the separate recovery window.

The response cap also holds for long comment lists. When one page passes it,
the `/implement-epic` GitHub list reads, the GitHub comment read-back, the
comment scan of a triage-controlled dependency change, the GitLab REST list
reads and the GitLab epic note read ask for that page again at each smaller
size in `LIST_PAGE_SIZES` (`crates/larch-core/src/forge.rs`), down to one row
a page. The page limit still counts pages of the largest size. A single row
that passes the cap on its own is refused, and the refusal names the route.

## Typed Service Boundaries

The [GitHub service inventory](../github-service-inventory.md) is the canonical
typed operation ledger. It records the adapter and command owner for each
operation and the clean-install coverage that holds the final boundary.

### Release and asset operations

The release boundary exposes typed methods for bounded listing, duplicate-safe
tag selection, policy reads and writes, draft create and update, publish,
upload, and bounded download. Draft validation binds version, PR head, tag,
source commit, mutable draft, three assets, digests, `LICENSE`, and attestations before
publication. Tags use the closed typed Git adapter. Callers use `scripts/larch.sh`
and the typed service boundaries, with no raw `gh`, raw Git, arbitrary HTTP,
or fallback.
Publication and installation stay with their owning callers.

Ambiguous create, upload, edit, publish, and Latest-promotion outcomes read back
the owning resource. A landed effect succeeds without another write. An
ambiguous draft create is not repeated when a temporary placeholder may still
be absent from the list response; a later staging run adopts it by identity.
Other mutations retry only after the owning read proves absence. Publication
preserves the prior Latest release. Promotion occurs only after immutable asset
and attestation verification, and verifies the final Latest postcondition.
Policy and draft edits always read back their state. Draft updates carry the
tag, target commit, title, and body together so a temporary GitHub
`untagged-*` association can be repaired by release id without creating a
second draft. Clear mutation responses are validated directly; ambiguous
responses still require an owning tag read. Body reconciliation accepts only
an exact match or GitHub's addition of one terminal newline.

Asset download uses an operation-specific host policy that differs from the
same-origin API continuation policy. A download may leave the API origin for a
signed content host. Each redirect hop must stay HTTPS, carry no embedded
credentials, never revisit a prior URL, and stay within the hop cap. The
credential is withheld on every cross-origin hop. The streamed body is bounded
by a per-asset byte cap, must advertise the binary octet-stream content type,
and is rejected if it ends before its declared length. A download is
cancellable. All its hops together may take 10 minutes, not the ordinary 60
seconds, and an error at that limit names the asset and the limit. The ordinary
10-second connect and 30-second read deadlines still apply, so a dead or
stalled connection fails sooner.

### Pull-request, review, and dependency operations

Pull-request, review, and dependency operations expose typed inputs only. The
fixed review-state GraphQL query fails closed on any `errors` member, including
partial data. Create reconciles ambiguity before retry. Merge uses the
live-mutation gate and validated repository, PR, exact lowercase 40- or 64-byte
head, and closed method inputs. Merge sends at most one request, then uses
bounded exact-head read-back after uncertainty. Result classes are fixed, and
untrusted response text never egresses.

The fixed issue-closure-reference GraphQL query accepts only a validated
repository and a bounded set of issue numbers. Its connection scan, page size,
and closure-reference fields are bounded; GraphQL errors, malformed pages, and
missing cursors return a typed failure. Backlog analysis records that failure as
degraded evidence rather than treating the closure field as complete.

Release preparation uses typed, bounded reads for the Latest release, PRs, and
companion issue titles. A dry run passes `release prepare --no-fetch` to use
the existing `origin/main` ref without fetching or changing Git refs.
Publication fetches through the typed Git CLI adapter,
checks ancestry through gix, and uses typed release and attestation services. It
publishes without changing Latest, verifies the immutable release, and only
then promotes it. Ambiguous promotion reads back Latest before a retry. The
final Latest state is verified. The release commands expose no raw Git, `gh`,
URL, GraphQL, or alternate implementation fallback.

Release policy verification reads only the immutable-release setting. It does
not enable merge commits or immutable releases, and it never writes repository
settings, rulesets, or bypass configuration. A disabled or unreadable required
setting fails closed with a fixed, secret-free diagnostic.

The dev-only release skill runs every release command with a driver built from
the checkout, never with an installed or stale binary. From the candidate cut
on, that driver must come from the source of the release. The skill keeps this
guarantee without a build after the version write:

- It builds the current checkout before its first Rust-backed command. That
  driver only prepares the release, because local `main` may lag it.
- Before the cut, one fence requires a source commit that is on `origin/main`
  and checks it out, but never over an ignored file. It then requires a
  checkout without uncommitted or untracked files, without ignored files in
  `crates/`, and without files that the index hides from `git status`. Only then
  does it run the same locked Cargo build, `make release-driver`. The source is
  the pinned `RELEASE_SHA`.
- That target deletes the driver first and names the target directory. A driver
  exists afterwards only if this build succeeded there.
- Cargo compiles again when a source file changed, and
  `crates/larch-lint/build.rs` covers a rule file that was added. Otherwise it
  only puts the matching executable back.
- The candidate version is written only in the release branch's own worktree.
  The checkout keeps its commit and the driver, so the two always agree.
- Every resumed step runs the fence again. The run that creates the candidate
  records the pin in the user's cache. That record is used only while the
  candidate's local branch exists. Without a usable record, the source of a
  merged release is the PR's merge commit, under the same `origin/main` check.
  If the driver itself is broken, the source is a `main` commit with the merged
  fix.

The first candidate commit differs from `RELEASE_SHA` only in version strings.
An updated branch, or a PR that merges after the pin, can add changes that are
in the release but not in the driver.

Every such command still enters through `scripts/larch.sh` with the checkout
root and driver supplied explicitly. The bootstrap refuses a driver whose
version is not the checkout's. A version alone cannot expose a stale driver, so
the guarantee rests on the fence. The driver is never shipped, so its build does
not optimize larch's own crates. It keeps the release profile, because `dev`
enables debug-only test hooks. `release build-assets` compiles the shipped binary
separately, fully optimized. One command may
use the installed plugin: recording a failed run in the run log when no driver
can be built.

Issue-dependency list, add, and remove use the shared live-mutation gate:
operator mode, or a regular non-symlink session file directly under a canonical
root that carries `LARCH_LIVE_MUTATION_OK=true` and the matching run ID. Writes
are idempotent and exact-read-back verified. Every write re-reads the client
first and rejects a protected target, unless the operation owns that target.
Triage calls also require expected `updated_at`, reject a stale target, and
return a new non-empty timestamp. A write whose check is `Enforce`, which
includes the triage-controlled path, also rejects exact `security` or
`vulnerability` labels and security-sensitive terms in the title, body, or any
comment. [Workflow trust](workflow-trust-and-mutations.md) names each caller's
check. Comment and dependency lists follow parsed same-origin HTTPS `Link`
continuations under shared byte, page, item, deadline, and cancellation bounds.
Malformed or incomplete comment evidence fails closed. Unavailable APIs and
transport errors are typed and redacted.

### Repository metadata reads

`larch_adapters::git::GixRepository` is the sole production implementation of
the core `RepositoryRead` port. It opens and discovers repositories with `gix`
ownership checks enabled, rejects reduced-trust ownership, and parses config in
strict mode. Each mutable-state query reopens through the same checks so later
ownership or config changes cannot reuse an earlier trusted handle. The
location method returns the immutable repository identity captured by the
trusted constructor.

The ordinary constructors read the caller's `GIT_WORK_TREE`, `GIT_INDEX_FILE`
and other `GIT_*` variables, as a git hook needs. The
`open_ignoring_environment` and `discover_ignoring_environment` constructors
ignore them, for a caller that names the repository itself. The
`/audit-epic-run` panel snapshot uses these, so its record describes the
repository it was given.

`larch gh remote-repo` and `larch gh resolve-repo` parse remote names and URLs
through this typed gix port and optional `GitHubService` metadata. Malformed or
hostile remote strings never become subprocess argv. They fail closed with the
legacy stderr contract. Service setup and metadata failures are retained for
origin fallback diagnostics and are never treated as instructions. These
commands do not invoke `gh` or an untyped Git subprocess.

The adapter performs local reads only. It exposes no mutation, network,
credential, or arbitrary Git command surface. Results preserve object IDs,
paths, config values, and remote URLs as bytes. Errors use fixed classes and do
not include repository paths, config values, remote credentials, or upstream
library diagnostics.

Status and typed tree changes follow the same reopen rule. Status uses the full
configured `gix` iterator and never writes its optional index-stat refreshes.
It compares recorded file times to the nanosecond where the index holds them, so
that a change of the same length in the second of its index entry counts even
after another program wrote the index without marking that entry. The settings
`gitoxide.core.useNsec`, `core.checkStat` and `core.trustctime` can narrow this.
The status inside a submodule compares whole seconds unless its own configuration
sets `gitoxide.core.useNsec`.
The strict `RepositoryRead::status` operation returns `UnsupportedSemantics`
before iteration for repository and worktree clean or process filter config. It
also rejects repository attributes that select conversion or configured filter
behavior. Typed tree changes reject configured textconv and external diff
drivers. Callers that need exact diff interpretation must route those
byte-sensitive cases through the closed exact-diff Git CLI operation.
Compatibility callers that consume only status and untracked names use
`GixRepository::local_status`; it retains configured filters and does not
promise exact diff semantics. User and system filter definitions remain
operator-owned config. Effective conversion attributes are queried through the
configured attribute stack. Discovery does not follow symlinks and fails closed
when the worktree traversal exceeds its entry cap. Typed results contain paths,
modes, IDs, and flags, but no file content or upstream diagnostic text.

### Git mutation compatibility

`git stage`, `git commit`, and `git amend-add` run through
`${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh`. The script is the sole production
bootstrap and version-validation entrypoint. Callers do not select an
implementation, execute `bin/larch` directly, or invoke Cargo.

Rust composes closed `AddRequest`, `CommitRequest`, and
`InterpretTrailersRequest` operations. The installed Git executable remains the
compatibility backend. Git owns hooks, clean and process filters, signing
programs, helpers, commit-message cleanup, index updates, refs, reflogs,
diagnostics, and exit status. Arguments are typed and byte-preserving. There is
no arbitrary Git argument surface. The process adapter clears ambient Git
repository overrides, inherits only its reviewed environment allowlist, sets
`GIT_TERMINAL_PROMPT=0`, bounds captured output, and terminates and reaps the Git
process group on timeout or cancellation.

`/implement-epic` compares two differing heads of a PR in a bare clone it makes
in a private system temporary directory and removes on return. The clone's own
configuration sets `core.hooksPath=/dev/null` before anything is fetched, so no
hook of the user's configuration runs. The fetches of the PR's head, its target
and, by full id, any other commit run Git with the operator's configuration, and
with `GIT_DIR` naming the clone, so that `safe.bareRepository` can't refuse it.
Only it holds what they need for transport and credentials: credential helpers,
`insteadOf` rewrites, proxies, CA files and SSH. Larch holds no Git credential
of its own to pass.

The bare clone may also read the objects of one other clone in place, named in
its `objects/info/alternates`, so that only what that clone lacks is fetched
(#10045). The lender is a clone that a step of a run under
`$TMPDIR/implement-epic` still has, of this user's runs of any epic, whose
`origin` is the very URL compared. Agents work in such a clone, so it may hold
commits that were never pushed. Larch takes a shared lock on that step's
`clones/` directory and holds it until the bare clone is removed, so no cleaning,
which needs the exclusive lock, deletes the objects meanwhile. A `clones/`
directory that is a symlink or that a cleaning holds, a shallow clone and a
partial clone lend nothing. Only objects are lent: no ref, hook or configuration
of the lender is used, and nothing is written to it. With no lender, or when the
fetch fails with one, the whole history is fetched. Nothing proves that the
project itself supplies each commit a lender had.

The heads compared, and a merged PR's base, are full commit
ids, so a rewritten URL can withhold one of those commits but not replace it. An
open PR's target branch is as trustworthy as the fetch a landing's merge-in
makes.

Commits, trees and merge bases are read from that clone in process, ignoring any
`GIT_*` variable of the caller that names a worktree, an index or objects.
The Git commands that make the clone, and those of the replay below, run with no
user or system Git configuration: `HOME` and `XDG_CONFIG_HOME` point at an empty
directory, `GIT_CONFIG_NOSYSTEM=1`, and `GIT_CONFIG_GLOBAL=/dev/null`.

`/implement-epic checks same` makes the same comparison with the same
config-isolated runner, and fetches nothing. It reads commits, trees and merge
bases from the owner's clone in process, ignoring the same variables. The replay
of either makes a throwaway `git clone --shared --no-checkout` of the clone it
reads in the system temporary directory and sets only local configuration there:
`core.hooksPath=/dev/null` so no hook runs, rerere and commit signing off, and a
fixed identity for the merge commit. The replay then checks out and merges in
that clone, which is removed afterwards. The owner's clone is only read, never
written.

All product Git mutations and network porcelain use the closed typed `GitCli`
adapter. Each method fixes its subcommand and validates refs, paths, remotes,
refspecs, config keys, and option combinations. Treat Git-launched hooks,
filters, signing tools, transports, credential helpers, merge drivers, and
editors as hostile. Bound and redact their output. Never accept a
repository-provided path as the `git` executable.

`docs/git-operation-inventory.md` is the checked ownership boundary.
`git-ownership` has no baseline or production suppression. It rejects inventory
or `gix` drift, direct or aliased Git construction, bound executables, raw or
generic argv, a widened typed surface, restored retired-runtime entrypoints or calls, and
the retired `push rebase` state machine. Only `#[cfg(test)]`,
`larch-test-support` fixture oracles, and the lint bootstrap are bounded
non-production exceptions.

Commit messages use a private temporary file. The command removes that file on
success, Git failure, hook rejection, signing failure, filter failure, and
cancellation. The default co-author trailer is prepared through Git's
`interpret-trailers` operation. `--no-trailer` skips only that operation.
Pathspec files may be absolute because recovery files live outside the
repository. Their paths reject empty, option-like, and NUL values. Repository
paths reject absolute paths, parent traversal, options, and NUL bytes.

Index-lock recovery is narrow. Larch removes only a regular, zero-byte
`.git/index.lock` after the repository's trusted Git directory is resolved and
no holder is found by `/proc`, by the macOS kernel, or, where neither can tell,
by the typed, bounded `lsof` host-utility probe. The kernel search has the time
limit of the `lsof` probe, and a search that failed, was cancelled, or ran past
the limit leaves the lock unverifiable. Right before the unlink, Larch compares
the path with the file it first checked, and a lock replaced meanwhile stays. It
verifies removal, retries the failed Git operation once, and reports the
decision. Non-empty, held, unreadable, symlink, or unverifiable locks remain
untouched. Branch-write protection is checked before staging or committing,
including the persisted original-branch prohibition used by the ship workflow.

### GitHub Actions operations

The Actions operation port builds repository, workflow, run, job, and check
paths only from validated typed inputs. Reads retry a bounded transient set
within the overall deadline and cap pages, items, body bytes, strings, and JSON
nesting. Rerun and dispatch mutations are serialized. They honor numeric
`Retry-After` pacing before read-back and report an ambiguous outcome when the
read-back cannot prove the mutation happened. The dispatch of the signing workflow
reads nothing back: GitHub's answer names the run, and without a clear answer the
dispatch has failed. A cancellation is confirmed by the state of the run.

The Rust-owned `ci status` and `ci wait` commands combine a typed pull-request
REST read, the fixed merge-state GraphQL query, typed check runs, a typed
combined commit-status rollup, a typed Git fetch, and local gix commit walks.
Where all of these passed, they ask `merge pr`'s judgement of the head too, which
reads what the base branch requires. A
non-timeout pull-request-state failure retains the legacy conservative
`UNKNOWN` conflict state and queries the fixed `pull/<number>/head` selector,
so the monitor can still consume independently validated check data; a deadline
remains a status failure. The commands are read-only and have no `gh api` or
alternate implementation fallback. `ci wait --output-file` publishes its `KEY=value`
result and completion marker through the shared private atomic wire writer.
Once no check goes on, both also read the head as `merge pr` does. After a failure
`ci wait` reads the steps and the log of each failed job, within the limits of a
log below and two minutes for each job's log. Only an address of the same repository on
`github.com` names a run or a job, and the address of a check is shown without its
query. Each log is redacted as a whole before its faults are read, and so are the
names of the checks. The list of all failures goes through the same writer to
`--failures-file`, else beside the output file or to the directory for temporary
files. Its text is untrusted evidence and says so.

The Rust-owned `merge pr` and `merge wait` commands use the same credential and
typed service boundary. Fixed GraphQL documents expose review state and merge
queue eligibility, and the queue write exposes only `enqueuePullRequest` for a
validated pull-request node and expected head object ID. Direct merges carry
the same expected-head precondition.
Every uncertain write receives bounded read-back without mutation resubmission;
an unproved outcome is reported as ambiguous. Diagnostics remain redacted and
bounded before they enter the `KEY=value` result envelope.

Workflow log archives have a 64 MiB and 60 second limit. The adapter follows at
most three redirects and rejects loops, URL credentials, fragments, plaintext,
unexpected content types, and oversize or incomplete streams. Redirect hosts
are limited to the documented `*.actions.githubusercontent.com` suffix and the
`productionresultssa<digits>.blob.core.windows.net` storage family. Octocrab
adds authorization only for `api.github.com`, so cross-origin log requests do
not carry `Authorization`. They preserve the signed query. A production-auth
loopback test checks both hops. Failures return redacted errors. One Actions
job's plain-text log, which protocol 2's `implement-epic post-merge` reads for
a failed checkout's error line, follows the same redirect, host, size, and time
rules, and accepts only `text/plain` or `application/octet-stream`. The error
line it prints has any secret redacted and is at most 200 characters.

`larch gh run-logs` emits selected failed-job log bytes unchanged to preserve
the legacy stdout contract. Callers must redact that output before writing it to
a model prompt, committed artifact, or other egress surface. The typed adapter
limits archive download and decompressed output to 64 MiB, limits archive
entries to 1,024, rejects malformed archives and oversized entries, and never
treats archive paths as local filesystem paths.

`larch ci-timing harness` parses untrusted workflow archives entirely in
memory. It applies the shared 64 MiB and 1,024 entry limits, caps entry-name
length, never extracts archive paths, and emits only schema-v2 timing fields
consumed by the rebalancer. The report includes the selected run identifiers
and bounded bootstrap diagnostics alongside target rows, so the consumer can
reject an incomplete cohort rather than infer missing startup cost. One timing
operation accepts at most 20 runs and retains at most 100,000 rows, 32 MiB of
label text, and 16,384 bytes per target. Harness input is also capped at 4,096
required targets. `larch ci-timing jobs`
derives harness wall-clock durations from typed Actions job records.
`larch ci-timing rust-jobs` uses the same bounded records for Rust coverage,
treats a legacy `rust-full` as one shard, and ignores the stable aggregate when
matrix jobs are present. Both report the same selected cohort.
`larch ci-timing merge-group-source` reads bounded workflow and job records to
resolve only a trusted producer run. All four commands use the Actions adapter
and the fixed GitHub credential boundary above; they do not call `gh api`,
accept raw URLs, or expose log text in their output.

## Implementation and Verification Owners

These owners and checks keep the boundaries above discoverable without
duplicating their operation ledgers:

| Boundary | Implementation and verification pointers |
| --- | --- |
| Release, attestations, bootstrap, upgrade | `.github/workflows/rust-release-assets.yaml`, `scripts/larch.sh`, `crates/larch-cli/src/release_plugin_runtime.rs`, `crates/larch-adapters/src/github/attestation.rs`, `crates/larch-cli/tests/release_assets.rs`, and the clean-install cases in `crates/larch-cli/tests/clean_install.rs` |
| Local patched copies | `scripts/larch.sh` (`check_patch`), `crates/larch-cli/src/patch_commands.rs`, and its `copy` and `tests` modules |
| GitHub credentials and operations | `crates/larch-adapters/src/github/`, `crates/larch-adapters/src/github_actions.rs`, the [GitHub service inventory](../github-service-inventory.md), and the `service-ownership` rule and tests in `crates/larch-lint/` |
| GitLab credentials and operations | `crates/larch-core/src/gitlab/`, `crates/larch-adapters/src/gitlab/`, forge selection in `crates/larch-core/src/forge.rs`, `crates/larch-adapters/src/forge.rs`, and `crates/larch-cli/src/forge_guard.rs`, the [GitLab service inventory](../gitlab-service-inventory.md), and the `service-ownership` rule and tests in `crates/larch-lint/` |
| Google ADC | `crates/larch-adapters/src/google_auth.rs`, the [Google service inventory](../google-service-inventory.md), and the `service-ownership` rule and tests in `crates/larch-lint/` |
| Vendor processes, credentials, descendants, and diagnostics | `crates/larch-core/src/process.rs`, `crates/larch-core/src/vendor/`, `crates/larch-core/src/vendor_diagnostics.rs`, `crates/larch-adapters/src/process.rs`, `crates/larch-adapters/src/vendor_diagnostics.rs`, `crates/larch-cli/src/launcher_support.rs`, and the `command-registry`, `larch-runtime-entrypoint`, `codex-exec-auth`, and `subprocess-via-runner` rules and tests in `crates/larch-lint/` |
| Object storage | `crates/larch-core/src/object_store.rs`, `crates/larch-adapters/src/google_storage.rs`, `crates/larch-adapters/src/s3_storage.rs`, `crates/larch-adapters/src/run_lifecycle.rs`, the [Google service inventory](../google-service-inventory.md), and their focused Rust tests |
| Repository reads and Git compatibility | `docs/git-operation-inventory.md`, `crates/larch-adapters/src/git/`, `crates/larch-adapters/tests/git_repository.rs`, `crates/larch-lint/src/rules/git_ownership.rs`, and the command registry clean-install cases |
