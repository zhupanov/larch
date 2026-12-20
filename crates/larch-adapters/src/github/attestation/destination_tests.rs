//! Genuine destination release bundles exercise the complete signature policy.

#[cfg(test)]
mod attestation_destination_tests {
    use super::super::{
        AttestationFuture, AttestationOperations, AttestationQuery, AttestationServiceError,
        AttestationServiceErrorKind, AttestationTransport, OctocrabAttestationTransport,
        TrustDomain, fixture_root, trust_root_failure,
    };
    use crate::github::OctocrabGitHubService;
    use larch_core::{
        ArtifactAttestationRequest, ImmutableReleaseAttestationRequest, ReleaseAssetSubject,
        ReleaseSourceCommit, ReleaseTag,
    };
    use sigstore_trust_root::TrustedRoot;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    const METADATA: &str = include_str!("../../../tests/fixtures/larch-destination-release.json");
    const PROVENANCE: &[u8] =
        include_bytes!("../../../tests/fixtures/larch-destination-provenance.sigstore.json");
    const RELEASE: &[u8] =
        include_bytes!("../../../tests/fixtures/larch-destination-release.sigstore.json");
    const ROTATED_METADATA: &str =
        include_str!("../../../tests/fixtures/larch-rotated-release.json");
    const ROTATED_RELEASE: &[u8] =
        include_bytes!("../../../tests/fixtures/larch-rotated-release.sigstore.json");
    const PRE_ROTATION_GITHUB_ROOT: &str =
        include_str!("../../../tests/fixtures/github-trusted-root-pre-rotation.json");

    struct Bundles(Mutex<Vec<Vec<u8>>>);

    impl AttestationTransport for Bundles {
        fn fetch_bundles<'a>(&'a self, _query: &'a AttestationQuery) -> AttestationFuture<'a> {
            let value = std::mem::take(&mut *self.0.lock().expect("bundles"));
            Box::pin(async move { Ok(value) })
        }
    }

    /// Serves the same bundles on every call, for repeated verification.
    struct Reusable(Vec<Vec<u8>>);

    impl AttestationTransport for Reusable {
        fn fetch_bundles<'a>(&'a self, _query: &'a AttestationQuery) -> AttestationFuture<'a> {
            let value = self.0.clone();
            Box::pin(async move { Ok(value) })
        }
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(future)
    }

    fn metadata() -> serde_json::Value {
        serde_json::from_str(METADATA).expect("captured release metadata")
    }

    fn tag() -> ReleaseTag {
        ReleaseTag::parse(metadata()["tag"].as_str().expect("tag")).expect("release tag")
    }

    fn commit() -> ReleaseSourceCommit {
        ReleaseSourceCommit::parse(metadata()["commit"].as_str().expect("commit"))
            .expect("release commit")
    }

    fn manifest() -> ReleaseAssetSubject {
        let captured = metadata();
        let item = captured["assets"]
            .as_array()
            .expect("assets")
            .iter()
            .find(|asset| {
                asset["name"]
                    .as_str()
                    .expect("name")
                    .ends_with("-manifest.json")
            })
            .expect("release manifest");
        ReleaseAssetSubject::new(
            item["name"].as_str().expect("name"),
            item["digest"].as_str().expect("digest"),
        )
        .expect("manifest subject")
    }

    fn artifact_request() -> ArtifactAttestationRequest {
        ArtifactAttestationRequest::new(manifest(), tag(), commit())
    }

    fn release_request() -> ImmutableReleaseAttestationRequest {
        release_request_from(METADATA)
    }

    fn release_request_from(text: &str) -> ImmutableReleaseAttestationRequest {
        let captured: serde_json::Value =
            serde_json::from_str(text).expect("captured release metadata");
        let tag = ReleaseTag::parse(captured["tag"].as_str().expect("tag")).expect("release tag");
        let commit = ReleaseSourceCommit::parse(captured["commit"].as_str().expect("commit"))
            .expect("release commit");
        let assets = captured["assets"]
            .as_array()
            .expect("assets")
            .iter()
            .map(|item| {
                ReleaseAssetSubject::new(
                    item["name"].as_str().expect("name"),
                    item["digest"].as_str().expect("digest"),
                )
                .expect("asset subject")
            })
            .collect();
        ImmutableReleaseAttestationRequest::new(tag, commit, assets).expect("release request")
    }

    fn artifact_failure(
        bundles: Vec<Vec<u8>>,
        request: &ArtifactAttestationRequest,
    ) -> AttestationServiceErrorKind {
        let transport = Bundles(Mutex::new(bundles));
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_artifact(request),
        )
        .expect_err("artifact refusal")
        .kind()
    }

    fn release_failure(
        bundles: Vec<Vec<u8>>,
        request: &ImmutableReleaseAttestationRequest,
    ) -> AttestationServiceErrorKind {
        let transport = Bundles(Mutex::new(bundles));
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_immutable_release(request),
        )
        .expect_err("release refusal")
        .kind()
    }

    #[test]
    fn accepts_real_destination_build_and_immutable_release_bundles() {
        let transport = Bundles(Mutex::new(vec![PROVENANCE.to_vec()]));
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_artifact(&artifact_request()),
        )
        .expect("authentic destination build attestation");
        let transport = Bundles(Mutex::new(vec![RELEASE.to_vec()]));
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_immutable_release(&release_request()),
        )
        .expect("authentic destination immutable release attestation");
    }

    #[test]
    fn accepts_release_bundle_signed_after_github_key_rotation() {
        let transport = Bundles(Mutex::new(vec![ROTATED_RELEASE.to_vec()]));
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_immutable_release(&release_request_from(ROTATED_METADATA)),
        )
        .expect("immutable release attestation signed by GitHub's 2026-11-20 keys");
    }

    #[test]
    fn rejects_wrong_digest_commit_and_tag_from_otherwise_valid_destination_bundle() {
        let wrong_digest = ArtifactAttestationRequest::new(
            ReleaseAssetSubject::new(
                manifest().name(),
                "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            )
            .expect("wrong digest"),
            tag(),
            commit(),
        );
        let wrong_commit = ArtifactAttestationRequest::new(
            manifest(),
            tag(),
            ReleaseSourceCommit::parse("1111111111111111111111111111111111111111")
                .expect("wrong commit"),
        );
        let wrong_tag = ArtifactAttestationRequest::new(
            manifest(),
            ReleaseTag::parse("v99.0.0").expect("wrong tag"),
            commit(),
        );
        for request in [wrong_digest, wrong_commit, wrong_tag] {
            assert_eq!(
                artifact_failure(vec![PROVENANCE.to_vec()], &request),
                AttestationServiceErrorKind::Verification
            );
        }
    }

    #[test]
    fn rejects_incomplete_release_subjects_and_wrong_predicate() {
        let mut assets = release_request().assets().to_vec();
        let _ = assets.pop();
        let incomplete = ImmutableReleaseAttestationRequest::new(tag(), commit(), assets)
            .expect("bounded incomplete request");
        assert_eq!(
            release_failure(vec![RELEASE.to_vec()], &incomplete),
            AttestationServiceErrorKind::Verification
        );
        assert_eq!(
            artifact_failure(vec![RELEASE.to_vec()], &artifact_request()),
            AttestationServiceErrorKind::Verification
        );
        assert_eq!(
            release_failure(vec![PROVENANCE.to_vec()], &release_request()),
            AttestationServiceErrorKind::Verification
        );
    }

    #[test]
    fn rejects_broken_signature_certificate_transparency_and_duplicate_bundles() {
        let mut certificate: serde_json::Value =
            serde_json::from_slice(PROVENANCE).expect("bundle");
        certificate["verificationMaterial"]["certificate"]["rawBytes"] = "AA==".into();
        let mut transparency: serde_json::Value =
            serde_json::from_slice(PROVENANCE).expect("bundle");
        transparency["verificationMaterial"]["tlogEntries"] = serde_json::json!([]);
        let mut signature: serde_json::Value = serde_json::from_slice(PROVENANCE).expect("bundle");
        signature["dsseEnvelope"]["signatures"][0]["sig"] = "AA==".into();
        for changed in [certificate, transparency, signature] {
            assert_eq!(
                artifact_failure(
                    vec![serde_json::to_vec(&changed).expect("changed bundle")],
                    &artifact_request(),
                ),
                AttestationServiceErrorKind::Verification
            );
        }
        assert_eq!(
            artifact_failure(
                vec![PROVENANCE.to_vec(), PROVENANCE.to_vec()],
                &artifact_request(),
            ),
            AttestationServiceErrorKind::Verification
        );
        assert_eq!(
            release_failure(vec![RELEASE.to_vec(), RELEASE.to_vec()], &release_request()),
            AttestationServiceErrorKind::Verification
        );
    }

    #[test]
    fn rotated_release_bundle_needs_the_post_rotation_github_root() {
        let request = release_request_from(ROTATED_METADATA);
        let transport = Reusable(vec![ROTATED_RELEASE.to_vec()]);
        let stale = |domain: TrustDomain| {
            assert_eq!(domain, TrustDomain::GitHub);
            TrustedRoot::from_json(PRE_ROTATION_GITHUB_ROOT).map_err(|_| trust_root_failure())
        };
        assert_eq!(
            run(AttestationOperations::with_fixed_roots(&transport, stale)
                .verify_immutable_release(&request))
            .expect_err("pre-rotation root lacks GitHub's 2026-11-20 keys")
            .kind(),
            AttestationServiceErrorKind::Verification
        );
        run(
            AttestationOperations::with_fixed_roots(&transport, fixture_root)
                .verify_immutable_release(&request),
        )
        .expect("post-rotation root verifies the same bundle");
    }

    #[test]
    fn artifact_verification_uses_the_injected_public_good_root() {
        let transport = Reusable(vec![PROVENANCE.to_vec()]);
        let wrong_root = |_: TrustDomain| fixture_root(TrustDomain::GitHub);
        assert_eq!(
            run(
                AttestationOperations::with_fixed_roots(&transport, wrong_root)
                    .verify_artifact(&artifact_request())
            )
            .expect_err("GitHub root cannot verify public-good provenance")
            .kind(),
            AttestationServiceErrorKind::Verification
        );
    }

    #[test]
    fn each_domain_root_loads_once_per_operations_instance() {
        let transport = Reusable(vec![PROVENANCE.to_vec(), RELEASE.to_vec()]);
        let public_good = AtomicU32::new(0);
        let github = AtomicU32::new(0);
        let counting = |domain: TrustDomain| {
            match domain {
                TrustDomain::PublicGood => public_good.fetch_add(1, Ordering::SeqCst),
                TrustDomain::GitHub => github.fetch_add(1, Ordering::SeqCst),
            };
            fixture_root(domain)
        };
        let operations = AttestationOperations::with_fixed_roots(&transport, counting);
        for _ in 0..3 {
            run(operations.verify_artifact(&artifact_request())).expect("artifact");
            run(operations.verify_immutable_release(&release_request())).expect("release");
        }
        assert_eq!(public_good.load(Ordering::SeqCst), 1);
        assert_eq!(github.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_root_load_is_a_trust_root_error_and_is_retried_by_the_next_call() {
        let transport = Reusable(vec![RELEASE.to_vec()]);
        let calls = AtomicU32::new(0);
        let flaky = |domain: TrustDomain| -> Result<TrustedRoot, AttestationServiceError> {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(trust_root_failure())
            } else {
                fixture_root(domain)
            }
        };
        let operations = AttestationOperations::with_fixed_roots(&transport, flaky);
        assert_eq!(
            run(operations.verify_immutable_release(&release_request()))
                .expect_err("root load failed")
                .kind(),
            AttestationServiceErrorKind::TrustRoot
        );
        run(operations.verify_immutable_release(&release_request()))
            .expect("a failed load leaves the root unset, so the next call loads it");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn unusable_trust_material_is_a_trust_root_error() {
        let mut root: serde_json::Value =
            serde_json::from_str(PRE_ROTATION_GITHUB_ROOT).expect("root json");
        root["certificateAuthorities"][0]["certChain"]["certificates"][0]["rawBytes"] =
            "AA==".into();
        let text = root.to_string();
        let transport = Reusable(vec![RELEASE.to_vec()]);
        let broken =
            |_: TrustDomain| TrustedRoot::from_json(&text).map_err(|_| trust_root_failure());
        assert_eq!(
            run(AttestationOperations::with_fixed_roots(&transport, broken)
                .verify_immutable_release(&release_request()))
            .expect_err("invalid trust material")
            .kind(),
            AttestationServiceErrorKind::TrustRoot
        );
    }

    /// Verify a published larch release end to end: live attestation bundles from
    /// the GitHub API and live trust roots from both TUF repositories.
    #[test]
    #[ignore = "requires LARCH_LIVE_ATTESTATION=1, LARCH_LIVE_ATTESTATION_RELEASE, and authenticated gh"]
    fn live_release_verifies_against_tuf_trust_roots() {
        if std::env::var("LARCH_LIVE_ATTESTATION").as_deref() != Ok("1") {
            return;
        }
        let path = std::env::var("LARCH_LIVE_ATTESTATION_RELEASE")
            .expect("set release metadata JSON: tag, commit, assets[name, digest]");
        let text = std::fs::read_to_string(path).expect("release metadata");
        let release = release_request_from(&text);
        run(async {
            let cancellation = crate::runtime::Cancellation::new();
            let runner = crate::process::TokioProcessRunner::default();
            let working_directory = std::env::current_dir().expect("cwd");
            let service =
                OctocrabGitHubService::from_gh(&runner, &working_directory, &cancellation)
                    .await
                    .expect("live GitHub service must construct");
            let transport = OctocrabAttestationTransport::new(&service, &cancellation);
            let operations = AttestationOperations::new(&transport);
            let verified = operations
                .verify_immutable_release(&release)
                .await
                .expect("immutable release attestation");
            println!(
                "{} immutable release verified ({} assets)",
                release.tag().as_str(),
                verified.asset_count
            );
            for asset in release.assets() {
                let request = ArtifactAttestationRequest::new(
                    asset.clone(),
                    release.tag().clone(),
                    release.source_commit().clone(),
                );
                operations
                    .verify_artifact(&request)
                    .await
                    .expect("artifact provenance");
                println!("{} provenance verified", asset.name());
            }
        });
    }
}
