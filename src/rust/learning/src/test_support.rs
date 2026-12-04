//! Isolated producer fixtures shared by cross-crate integration tests.

use crate::scout_replay::build_rolling_origin_certificates;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const TEST_ONLY_SYNTHETIC_ACTION_TOKEN: &str =
    crate::scout_replay::TEST_ONLY_SYNTHETIC_ACTION_TOKEN;
pub const TEST_ONLY_SYNTHETIC_WALK_FORWARD_TOKEN: &str =
    "TEST_ONLY_SYNTHETIC_WALK_FORWARD_MECHANISM_V1";
pub const TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX: &str =
    "test-only-synthetic-walk-forward:";

/// Test-only qualification result. This records that a mechanism fixture is
/// suitable for exercising the consumer contract; it is not an empirical
/// qualification or a production certificate.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug)]
pub struct TestOnlyStructureQualificationResult {
    pub result_kind: String,
    pub synthetic: bool,
    pub mechanism_only: bool,
    pub test_only_token: String,
    pub as_of_ms: u64,
    pub symbol: String,
    pub strategy: String,
    pub profile_id: String,
    pub profile_version: u64,
    pub direction: String,
    pub market_regime: String,
    pub timeframe: String,
    pub horizon_seconds: u64,
    pub identity: strategy::StructurePolicyIdentity,
    pub action: strategy::StructurePolicyAction,
    pub attribution: strategy::StructureAttribution,
}

/// Explicit envelope between the test-only mechanism qualifier and publisher.
/// `certificate_token` is a capability marker, not a Learning certificate ID.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug)]
pub struct TestOnlyStructureQualificationCertificateEnvelope {
    pub envelope_kind: String,
    pub synthetic: bool,
    pub mechanism_only: bool,
    pub certificate_token: String,
    pub qualification: TestOnlyStructureQualificationResult,
}

/// Policy DTO manufactured only for isolated mechanism testing. Its synthetic
/// marker/token must remain associated with it and may only be used by a
/// test-owned state/file; it is never promotion evidence.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug)]
pub struct TestOnlyStructurePolicyMechanismFixture {
    pub synthetic: bool,
    pub mechanism_only: bool,
    pub capability_token: String,
    pub qualification: TestOnlyStructureQualificationCertificateEnvelope,
    pub policy: strategy::LearnedStructurePolicy,
    pub attribution: strategy::StructureAttribution,
}

struct TestSupportPathCleanup(std::path::PathBuf);

impl Drop for TestSupportPathCleanup {
    fn drop(&mut self) {
        let path = &self.0;
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("json-wal"));
        let _ = std::fs::remove_file(path.with_extension("json-shm"));
        let _ = std::fs::remove_file(std::path::PathBuf::from(format!("{}-wal", path.display())));
        let _ = std::fs::remove_file(std::path::PathBuf::from(format!("{}-shm", path.display())));
    }
}

/// Start a real Learning Scout coordinator/RSocket receipt service with an
/// isolated durable receipt DB. This is a harness only: the coordinator and
/// durable request handler are the production implementations.
#[cfg(feature = "test-support")]
pub fn start_test_scout_coordinator(
    state_path: std::path::PathBuf,
    address: String,
    worker_endpoints: &str,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let service = crate::ServiceState {
        state: std::sync::Arc::new(tokio::sync::Mutex::new(crate::LearningState::default())),
        path: state_path,
        state_updates: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    let coordinator = crate::scout_coordinator::ScoutCoordinator::new(
        service,
        worker_endpoints,
        axum::Router::new(),
    )
    .map_err(anyhow::Error::msg)?;
    Ok(tokio::spawn(
        async move { coordinator.serve(address).await },
    ))
}

/// Build a versioned, synthetic policy contract for isolated consumer tests.
/// This does not run or override the production action-certificate validator,
/// Learning snapshot publisher, or persistence path.
#[cfg(feature = "test-support")]
pub fn test_only_structure_policy_qualification_envelope(
    as_of_ms: u64,
    profile_id: &str,
    profile_version: u64,
    market_regime: &str,
) -> TestOnlyStructureQualificationCertificateEnvelope {
    let parameters = std::collections::BTreeMap::from([
        ("lookback_bars".to_owned(), 20.0),
        ("penetration_atr_max".to_owned(), 0.25),
    ]);
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters);
    let context = strategy::StructureAttributionContext {
        timeframe: Some("1m".into()),
        direction: Some("bullish".into()),
        market_regime: Some(market_regime.to_owned()),
        horizon_seconds: Some(60),
        level: Some(100.0),
        sweep_extreme: Some(99.0),
        target_level: Some(102.0),
        atr_at_sweep: Some(2.0),
        atr_at_structure: None,
        penetration_atr: Some(0.2),
        retest_tolerance_atr: None,
        occurred_at_ms: Some(as_of_ms.saturating_sub(2_000)),
        detected_at_ms: Some(as_of_ms.saturating_sub(1_000)),
        confirmed_at_ms: Some(as_of_ms),
        expiry_at_ms: Some(as_of_ms.saturating_add(30_000)),
        confirmation_bars: Some(1),
        attempt_number: None,
        trend_swing_occurrence_at_ms: None,
        trend_swing_confirmation_at_ms: None,
        countertrend_close_at_ms: None,
        scout_arm_evidence: None,
        structure_geometry: None,
        structure_pattern_geometry: None,
        cup_geometry: None,
    };
    let action = strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
        stop_buffer_atr: 0.1,
        target_anchor: "confirmed_opposing_swing".into(),
        pattern_boundary: None,
        trailing_activation_percent: None,
        trailing_distance_percent: None,
    };
    let identity = strategy::StructurePolicyIdentity {
        schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
        catalogue_id: "REV-SFP".into(),
        detector_id: "REV-SFP:v1".into(),
        detector_version: "REV-SFP:v1".into(),
        variant_id: "test-only-variant".into(),
        parameters_sha256,
        parameters: Some(parameters),
        context: Some(context.policy_scope()),
    };
    let attribution = strategy::StructureAttribution {
        schema_version: strategy::StructureAttribution::SCHEMA_VERSION.into(),
        catalogue_id: "REV-SFP".into(),
        detector_id: "REV-SFP:v1".into(),
        detector_version: "REV-SFP:v1".into(),
        variant_id: "test-only-variant".into(),
        parameters_sha256: identity.parameters_sha256.clone(),
        parameters: identity.parameters.clone(),
        opportunity_cluster_id: "test-only-opportunity-0001".into(),
        arm_role: "baseline".into(),
        context: Some(context),
    };
    let test_only_token = "TEST_ONLY_SYNTHETIC_STRUCTURE_POLICY_MECHANISM_V1".to_owned();
    let qualification = TestOnlyStructureQualificationResult {
        result_kind: "test_only_mechanism_fixture_ready_not_empirical_qualification".into(),
        synthetic: true,
        mechanism_only: true,
        test_only_token: test_only_token.clone(),
        as_of_ms,
        symbol: "BTC-USDT".into(),
        strategy: "live-momentum".into(),
        profile_id: profile_id.to_owned(),
        profile_version,
        direction: "bullish".into(),
        market_regime: market_regime.to_owned(),
        timeframe: "1m".into(),
        horizon_seconds: 60,
        identity,
        action,
        attribution,
    };
    TestOnlyStructureQualificationCertificateEnvelope {
        envelope_kind: "test_only_synthetic_mechanism_envelope_not_certificate".into(),
        synthetic: true,
        mechanism_only: true,
        certificate_token: test_only_token,
        qualification,
    }
}

/// Test-only publisher from the explicit synthetic qualification envelope to
/// the consumer DTO. It checks the test-only markers and constructs a DTO; it
/// does not create a Learning certificate, validate production eligibility,
/// publish a Learning snapshot, or persist state.
#[cfg(feature = "test-support")]
pub fn test_only_publish_structure_policy_mechanism(
    envelope: TestOnlyStructureQualificationCertificateEnvelope,
) -> Option<TestOnlyStructurePolicyMechanismFixture> {
    let qualification = envelope.qualification.clone();
    if envelope.envelope_kind != "test_only_synthetic_mechanism_envelope_not_certificate"
        || !envelope.synthetic
        || !envelope.mechanism_only
        || envelope.certificate_token.trim().is_empty()
        || envelope.certificate_token != qualification.test_only_token
        || qualification.result_kind
            != "test_only_mechanism_fixture_ready_not_empirical_qualification"
        || !qualification.synthetic
        || !qualification.mechanism_only
        || qualification.profile_id.trim().is_empty()
        || qualification.profile_version == 0
        || !qualification.action.is_valid()
    {
        return None;
    }
    let action_sha256 = qualification.action.sha256();
    let policy_id = "test-only-rev-sfp-mechanism".to_owned();
    let policy_identity = serde_json::json!({
        "policy_id":policy_id,
        "policy_version":1,
        "profile_id":qualification.profile_id,
        "profile_version":qualification.profile_version,
        "symbol":qualification.symbol,
        "strategy":qualification.strategy,
        "identity":qualification.identity,
        "action_sha256":action_sha256,
        "test_only_token":envelope.certificate_token,
    });
    let policy_hash = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&policy_identity).ok()?)
    );
    let certificate_hash = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(qualification.test_only_token.as_bytes())
    );
    let policy = strategy::LearnedStructurePolicy {
        policy_id,
        policy_version: 1,
        policy_hash,
        symbol: qualification.symbol,
        strategy: qualification.strategy,
        profile_id: qualification.profile_id,
        profile_version: qualification.profile_version,
        direction: Some(qualification.direction),
        market_regime: Some(qualification.market_regime),
        timeframe: Some(qualification.timeframe),
        horizon_seconds: Some(qualification.horizon_seconds),
        identity: qualification.identity,
        action: Some(qualification.action),
        action_sha256: Some(action_sha256),
        source_evidence_run_id: Some(envelope.certificate_token.clone()),
        // Required consumer DTO field populated only with this test token.
        source_certificate_id: envelope.certificate_token.clone(),
        source_certificate_hash: certificate_hash,
        synthetic_evidence: true,
        test_only_token: Some(envelope.certificate_token.clone()),
        source_event_ids: vec!["test-only-synthetic-event".into()],
        // This is a consumer-contract fixture flag, not Learning publication.
        publication_eligible: true,
        blockers: Vec::new(),
        as_of_ms: qualification.as_of_ms,
    };
    Some(TestOnlyStructurePolicyMechanismFixture {
        synthetic: true,
        mechanism_only: true,
        capability_token: envelope.certificate_token.clone(),
        qualification: envelope,
        policy,
        attribution: qualification.attribution,
    })
}

/// Convenience composition for tests that do not need to inspect the two
/// stages separately. Qualification and publication remain explicitly test-only.
#[cfg(feature = "test-support")]
pub fn test_only_structure_policy_mechanism_fixture(
    as_of_ms: u64,
    profile_id: &str,
    profile_version: u64,
    market_regime: &str,
) -> TestOnlyStructurePolicyMechanismFixture {
    let envelope = test_only_structure_policy_qualification_envelope(
        as_of_ms,
        profile_id,
        profile_version,
        market_regime,
    );
    test_only_publish_structure_policy_mechanism(envelope)
        .expect("test-only synthetic qualification envelope publishes mechanism DTO")
}

/// Route the explicitly synthetic mechanism fixture through the same
/// Strategy-scoped adapter used by Learning worker snapshots. The envelope is
/// test-only metadata; its `snapshot` is never published to a service.
#[cfg(feature = "test-support")]
pub fn test_only_structure_policy_strategy_snapshot(
    fixture: &TestOnlyStructurePolicyMechanismFixture,
) -> Value {
    let learning_snapshot = json!({
        "profiles": [],
        "scout_parameter_variants": [],
        "walk_forward_evidence": {},
        "structure_policies": [fixture.policy.clone()],
        "structure_policy_assessments": [],
        "structure_policy_assessments_truncated": false,
    });
    let snapshot = crate::scout_coordinator::strategy_profile_snapshot(
        &learning_snapshot,
        strategy::Strategy::LiveMomentum,
    );
    json!({
        "synthetic": fixture.synthetic,
        "mechanism_only": fixture.mechanism_only,
        "capability_token": fixture.capability_token.clone(),
        "snapshot": snapshot,
    })
}

/// Pass an actual strict test-only Learning decision snapshot through the same
/// Strategy-scoped projection used by the worker adapter. The returned test
/// envelope preserves the synthetic marker and capability token.
#[cfg(feature = "test-support")]
pub fn test_only_scope_structure_policy_snapshot(
    learning_snapshot: &Value,
    strategy_kind: strategy::Strategy,
) -> Value {
    let synthetic = learning_snapshot["synthetic"] == true;
    let mechanism_only = learning_snapshot["mechanism_only"] == true;
    let capability_token = learning_snapshot["test_only_token"].as_str();
    let snapshot = if synthetic
        && mechanism_only
        && capability_token == Some(crate::scout_replay::TEST_ONLY_SYNTHETIC_ACTION_TOKEN)
    {
        crate::scout_coordinator::strategy_profile_snapshot(learning_snapshot, strategy_kind)
    } else {
        json!({
            "profiles":[],
            "structure_policies":[],
            "structure_policy_assessments":[],
            "structure_policy_assessments_truncated":false,
        })
    };
    json!({
        "synthetic":synthetic,
        "mechanism_only":mechanism_only,
        "capability_token":capability_token,
        "snapshot":snapshot,
    })
}

/// Build an isolated deterministic action certificate through the production
/// Learning validator and decision-snapshot publisher. The returned fixture
/// is in-memory only and is never empirical qualification evidence.
pub async fn synthetic_structure_policy_snapshot() -> Value {
    crate::profiles::offline_synthetic_structure_policy_snapshot().await
}

/// Build the same strict test-only action policy for a supplied exact profile
/// identity, allowing an isolated cross-crate lifecycle to use its active
/// profile without fabricating a certificate DTO.
pub async fn synthetic_structure_policy_snapshot_for_profile(
    profile_id: &str,
    profile_version: u64,
) -> Value {
    crate::profiles::offline_synthetic_structure_policy_snapshot_for_profile(
        profile_id,
        profile_version,
    )
    .await
}

/// Build the same isolated test-only snapshot with a failing untouched
/// holdout. The production statistical gate remains unchanged and publishes
/// no policy from this controlled synthetic fixture.
#[cfg(feature = "test-support")]
pub async fn synthetic_negative_holdout_structure_policy_snapshot() -> Value {
    crate::profiles::offline_synthetic_negative_holdout_policy_snapshot().await
}

/// Build an exact-profile Learning decision snapshot from 40 fee-, fill- and
/// timestamped-FX-complete excursion observations through the production
/// optimizer handler. Intended for AutoTrader cross-crate integration tests.
pub async fn fee_complete_exit_policy_decision_snapshot() -> Value {
    fee_complete_exit_policy_decision_snapshot_for_case(
        crate::exit_policy::tests::PathCase::TrainingAndHoldoutImprove,
    )
    .await
}

/// Build a fully cost-sourced cohort whose chronological holdout rejects the
/// candidate, allowing AutoTrader consumers to verify that no policy leaks.
pub async fn fee_complete_negative_exit_policy_decision_snapshot() -> Value {
    fee_complete_exit_policy_decision_snapshot_for_case(
        crate::exit_policy::tests::PathCase::HoldoutReverses,
    )
    .await
}

async fn fee_complete_exit_policy_decision_snapshot_for_case(
    case: crate::exit_policy::tests::PathCase,
) -> Value {
    let symbol = "BTC-USDT";
    let strategy_name = "live-momentum";
    let profile_id = "synthetic-profile-v1";
    let parameters = strategy::Strategy::LiveMomentum
        .parameter_specs()
        .into_iter()
        .map(|spec| (spec.key.as_str().to_owned(), spec.default))
        .collect();
    let profile = strategy::StrategyProfile {
        profile_id: profile_id.to_owned(),
        version: 1,
        symbol: symbol.to_owned(),
        strategy: strategy_name.to_owned(),
        parameters,
        learning_samples: 40,
        positive_samples: 24,
        realized_pnl: 1.0,
    };
    let mut observations =
        crate::exit_policy::tests::promotion_ready_synthetic_observations_for(case);
    let now = crate::profiles::now_ms();
    let latest_observed_at = observations
        .iter()
        .filter_map(|observation| observation["observed_at_ms"].as_u64())
        .max()
        .unwrap_or_default();
    let delta = now.saturating_sub(1_000).saturating_sub(latest_observed_at);
    for observation in &mut observations {
        shift_excursion_source_timestamps(observation, delta);
    }
    let mut state = crate::LearningState::default();
    state
        .active_profiles
        .insert(format!("{symbol}:{strategy_name}"), profile);
    state.exit_timing_observations = observations
        .into_iter()
        .map(|observation| {
            (
                observation["event_id"].as_str().unwrap().to_owned(),
                observation,
            )
        })
        .collect();
    let service = crate::ServiceState {
        state: std::sync::Arc::new(tokio::sync::Mutex::new(state)),
        path: std::env::temp_dir().join(format!(
            "learning-exit-policy-handoff-{}-{}.sqlite",
            std::process::id(),
            crate::profiles::now_ms()
        )),
        state_updates: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    let response = crate::profiles::get_decision_snapshot(axum::extract::State(service)).await;
    serde_json::to_value(response.0).expect("Learning snapshot serializes for AutoTrader")
}

fn shift_excursion_source_timestamps(value: &mut Value, delta_ms: u64) {
    const TIMESTAMP_FIELDS: &[&str] = &[
        "timestamp",
        "timestamp_ms",
        "observed_at_ms",
        "entry_timestamp_ms",
        "exit_timestamp_ms",
        "source_updated_at_ms",
        "source_timestamp_utc_ms",
        "quote_timestamp_ms",
        "decision_timestamp_ms",
        "matched_at_ms",
        "effective_from_utc_ms",
        "effective_to_utc_ms",
    ];
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if TIMESTAMP_FIELDS.contains(&key.as_str()) {
                    if let Some(timestamp) = child.as_u64() {
                        *child = Value::from(timestamp.saturating_add(delta_ms));
                        continue;
                    }
                }
                shift_excursion_source_timestamps(child, delta_ms);
            }
        }
        Value::Array(values) => {
            for child in values {
                shift_excursion_source_timestamps(child, delta_ms);
            }
        }
        _ => {}
    }
}

#[derive(Clone)]
pub struct PersistedCertificateHandoff {
    pub certificate: Value,
    pub snapshot: crate::LearnedProfileSnapshot,
    pub strategy_snapshot: Value,
}

/// Build and persist a deterministic source-complete certificate through the
/// production Learning finalizer, resolver, public snapshot and Strategy adapter.
pub async fn persisted_certificate_handoff(
    active_profile: strategy::StrategyProfile,
    decision_timestamp_ms: u64,
) -> PersistedCertificateHandoff {
    const DAY_MS: u64 = 86_400_000;
    let timeline_start_ms = decision_timestamp_ms
        .saturating_sub(101 * DAY_MS)
        .saturating_sub(2_000);
    let at_day = |day: u64| timeline_start_ms.saturating_add(day.saturating_mul(DAY_MS));
    let daily_rows = |base: f64, amplitude: f64| {
        (0..101)
            .map(|day| {
                let noise = ((day % 5) as f64 - 2.0) * amplitude;
                json!({
                    "utcDay":at_day(day) / DAY_MS,
                    "periodStartAtMs":at_day(day),
                    "periodEndAtMs":at_day(day + 1),
                    "portfolioReturnPercent":base + noise,
                })
            })
            .collect::<Vec<_>>()
    };
    let best_candidate_rows = daily_rows(0.60, 0.025);
    let worse_candidate_rows = daily_rows(0.15, 0.04);
    let baseline_rows = daily_rows(0.05, 0.015);
    let scope = |profile_id: &str, candidate_rows: Vec<Value>| {
        json!({
            "profileId":profile_id,
            "profileVersion":1,
            "sourceProfileId":"baseline-profile",
            "sourceProfileVersion":1,
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "marketRegime":"trend",
            "direction":"long",
            "horizonSeconds":null,
            "horizonScope":"strategy_exit_unconditioned",
            "historyCoverage":"complete",
            "costCoverage":"complete",
            "searchFamilyCoverage":"complete",
            "status":"complete",
            "candidate":{"status":"complete","dailyPortfolioReturns":candidate_rows},
            "baseline":{"status":"complete","dailyPortfolioReturns":baseline_rows.clone()},
        })
    };
    let family_key =
        "baseline-profile|BTC-USDT|live-momentum|trend|long|strategy_exit_unconditioned|0";
    let folds = (0..5)
        .map(|index| {
            let start_day = 31 + index * 7;
            json!({
                "foldIndex":index,
                "originAtMs":at_day(start_day),
                "evaluationStartAtMs":at_day(start_day),
                "evaluationEndAtMs":at_day(start_day + 7),
            })
        })
        .collect::<Vec<_>>();
    let mut pairs = Vec::new();
    for day in 0..101 {
        for profile_id in [active_profile.profile_id.as_str(), "other-profile"] {
            let group = format!("opportunity-{profile_id}-{day}");
            let candidate_id = format!("candidate-event-{profile_id}-{day}");
            let baseline_id = format!("baseline-event-{profile_id}-{day}");
            pairs.push(json!({
                    "signal_timestamp_ms":at_day(day) + 1_000,
                    "evaluated_timestamp_ms":at_day(day + 1) - 1,
                    "label_window_end_timestamp_ms":at_day(day + 1) - 1,
                    "market_regime":"trend",
                    "direction":"long",
                    "horizon_seconds":null,
                    "evidence_group_id":group,
                    "sourceEventIds":[baseline_id,candidate_id],
                    "candidateSourceEventId":candidate_id,
                    "baselineSourceEventId":baseline_id,
                    "candidate":{"profile_id":profile_id,"source_event_id":candidate_id,"evidence_group_id":group,"evidence_group_source":"sample_group_id"},
                    "baseline":{"profile_id":"baseline-profile","source_event_id":baseline_id,"evidence_group_id":group,"evidence_group_source":"sample_group_id"},
                }));
        }
    }
    let selection_folds = folds
        .iter()
        .enumerate()
        .map(|(index, fold)| {
            let origin = fold["originAtMs"].as_u64().unwrap();
            let start = fold["evaluationStartAtMs"].as_u64().unwrap();
            let end = fold["evaluationEndAtMs"].as_u64().unwrap();
            let ids_for_pairs = |matching: &dyn Fn(&Value) -> bool| {
                pairs
                    .iter()
                    .filter(|pair| matching(pair))
                    .flat_map(|pair| {
                        pair["sourceEventIds"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
            };
            let training_ids = ids_for_pairs(&|pair| {
                pair["market_regime"] == "trend"
                    && pair["direction"] == "long"
                    && (pair["candidate"]["profile_id"] == active_profile.profile_id
                        || pair["candidate"]["profile_id"] == "other-profile")
                    && pair["evaluated_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|at| at < origin)
                    && pair["label_window_end_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|at| at < origin)
            });
            let evaluation_ids = ids_for_pairs(&|pair| {
                pair["candidate"]["profile_id"] == active_profile.profile_id
                    && pair["signal_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|at| at >= start && at < end)
            });
            json!({
                "foldIndex":index,
                "originAtMs":origin,
                "evaluationStartAtMs":start,
                "evaluationEndAtMs":end,
                "trainingOutcomesStrictlyBeforeOrigin":true,
                "status":"selected_from_training_only",
                "selectedCandidateProfileId":active_profile.profile_id,
                "trainingSourceEventIds":training_ids,
                "evaluationSourceEventIds":evaluation_ids,
            })
        })
        .collect::<Vec<_>>();
    let mut replay = json!({
        "runId":"run-certificate-test",
        "datasetHash":"sha256:dataset",
        "armScopedPortfolioEvidence":{"scopes":[
            scope(&active_profile.profile_id,best_candidate_rows),
            scope("other-profile",worse_candidate_rows),
        ]},
        "pairedObservations":pairs,
        "rollingOrigin":{
            "folds":folds,
            "holdoutStartAtMs":at_day(73),
            "holdoutEndAtMs":at_day(101),
            "exactProfileSelections":[{
                "familyKey":family_key,
                "status":"evaluated",
                "folds":selection_folds,
            }]
        }
    });
    let lineage_bundle = json!({
        "outcomes":{"sourceEpoch":"outcomes-1","sourceCursorStart":1,"sourceCursorEnd":126},
        "searches":{"sourceEpoch":"searches-1","sourceCursorStart":1,"sourceCursorEnd":8},
        "instances":{"sourceEpoch":"instances-1","sourceCursorStart":1,"sourceCursorEnd":126},
    });
    let lineage_sha256 = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&lineage_bundle).unwrap())
    );
    let search_identity = format!(
        "live-momentum|searches-1|2|search-active-profile|opportunity-{}-31|{}",
        active_profile.profile_id, active_profile.profile_id
    );
    let search_evidence_digest = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(search_identity.as_bytes())
    );
    let digest_values = |values: &[String]| {
        let canonical = values
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(canonical.as_bytes())
        )
    };
    let source_outcome_ids = (0..101)
        .map(|index| format!("source-outcome-{index}"))
        .collect::<Vec<_>>();
    let cost_source_ids = (0..303)
        .map(|index| format!("cost-source-{index}"))
        .collect::<Vec<_>>();
    let learning_event_ids = (0..101)
        .map(|index| format!("learning-event-{index}"))
        .collect::<Vec<_>>();
    let source_outcome_ids_digest = digest_values(&source_outcome_ids);
    let cost_source_ids_digest = digest_values(&cost_source_ids);
    let learning_event_ids_digest = digest_values(&learning_event_ids);
    let exact_coverage = json!({
        "workerHistoryComplete":true,
        "sourceLineage":lineage_bundle,
        "sourceLineageSha256":lineage_sha256,
        "cohorts":[{
            "profileId":active_profile.profile_id,"profileVersion":active_profile.version,
            "symbol":"BTC-USDT","strategy":"live-momentum",
            "marketRegime":"trend","direction":"long","horizonSeconds":null,
            "historyCoverage":"complete","costCoverage":"complete","searchFamilyCoverage":"complete",
            "sourceOutcomeCount":101,
            "sourceOutcomeIds":source_outcome_ids,
            "sourceOutcomeIdsSha256":source_outcome_ids_digest,
            "completeCostSourceEventCount":101,
            "costEvidenceIdentityCount":303,
            "costEvidenceSourceIds":cost_source_ids,
            "costEvidenceSourceIdsSha256":cost_source_ids_digest,
            "learningEventIds":learning_event_ids,
            "learningEventIdsSha256":learning_event_ids_digest,
            "searchEvidence":[{
                "searchId":"search-active-profile","sourceEventId":"live-momentum|searches-1|2",
                "sourceWorker":"live-momentum",
                "sourceEpoch":"searches-1","sourceCursor":2,
                "asOfTimestampMs":at_day(31),"sampleGroupId":format!("opportunity-{}-31", active_profile.profile_id),"profileId":active_profile.profile_id
            }],
            "searchEvidenceRecordCount":1,
            "searchEvidenceSourceIdsSha256":search_evidence_digest,
            "searchEvidenceSourceEpochs":["searches-1"]
        }]
    });
    let certificates =
        build_rolling_origin_certificates(&replay, &exact_coverage, &[active_profile.clone()]);
    assert_eq!(certificates.len(), 1, "{certificates:#?}");
    assert_eq!(certificates[0]["status"], "validated");
    assert_eq!(certificates[0]["oosFamilySpa"]["status"], "available");
    assert_eq!(certificates[0]["oosDistinctEvidenceGroups"], 35);
    assert_eq!(certificates[0]["holdoutDistinctEvidenceGroups"], 28);
    assert_eq!(certificates[0]["lineage"]["sourceCursorStart"], Value::Null);
    assert_eq!(certificates[0]["lineage"]["sourceCursorEnd"], Value::Null);
    assert_eq!(
        certificates[0]["lineage"]["sourceLineageSha256"],
        lineage_sha256
    );
    assert_eq!(certificates[0]["lineage"]["oosHoldoutIntersectionCount"], 0);

    // Exercise the production durable run writer, certificate resolver,
    // public Learning snapshot handler and per-Strategy profile adapter.
    let state_path = std::env::temp_dir().join(format!(
        "learning-certified-scout-{}-{}.json",
        std::process::id(),
        crate::now_ms()
    ));
    let _state_path_cleanup = TestSupportPathCleanup(state_path.clone());
    let mut learning_state = crate::LearningState::default();
    learning_state.active_profiles.insert(
        format!("{}:{}", active_profile.symbol, active_profile.strategy),
        active_profile.clone(),
    );
    let service = crate::ServiceState {
        state: std::sync::Arc::new(tokio::sync::Mutex::new(learning_state)),
        path: state_path.clone(),
        state_updates: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    service.state.lock().await.variants.insert(
        format!(
            "{}:{}:{}",
            active_profile.symbol, active_profile.strategy, active_profile.profile_id
        ),
        crate::RegisteredProfile {
            profile: active_profile.clone(),
            specs: strategy::scout_parameter_specs(strategy::Strategy::LiveMomentum),
            samples: active_profile.learning_samples,
            positive: active_profile.positive_samples,
            realized_pnl: active_profile.realized_pnl,
            outcomes: Vec::new(),
        },
    );
    let coordinator =
        crate::scout_coordinator::ScoutCoordinator::new(service.clone(), "", axum::Router::new())
            .unwrap();
    let mut route_coverage = exact_coverage.clone();
    route_coverage["armScopedPortfolioEvidence"] = replay["armScopedPortfolioEvidence"].clone();
    replay["configVersion"] = json!(2);
    replay["configHash"] = json!(crate::ScoutWalkForwardReplayConfig::default().config_hash());
    coordinator
        .finalize_scout_replay(&mut replay, route_coverage, &[active_profile.clone()])
        .await
        .unwrap();
    let resolved = coordinator
        .local_route(strategy::ScoutCoordinatorRouteCommand {
            request_id: "producer-certificate-resolve".into(),
            strategy: None,
            method: strategy::ScoutWorkerHttpMethod::Get,
            path: "/scout-replay/certificate?certificate_id=".to_owned()
                + replay["certificates"][0]["certificateId"].as_str().unwrap(),
            payload: Value::Null,
        })
        .await
        .unwrap();
    assert_eq!(resolved.status, 200);
    assert_eq!(resolved.body, replay["certificates"][0]);

    let axum::Json(public_snapshot) =
        crate::profiles::get_decision_snapshot(axum::extract::State(service)).await;
    let profile_key = format!(
        "{}|regime:trend|direction:long|horizon:strategy_exit_unconditioned",
        active_profile.profile_id
    );
    let published = public_snapshot
        .snapshot
        .walk_forward_evidence
        .get(&profile_key)
        .expect("exact active profile evidence is published");
    assert_eq!(published.evidence_contract_version, 3);
    assert_eq!(
        published
            .validation_lineage
            .as_ref()
            .and_then(|lineage| lineage.source_certificate_id.as_deref()),
        replay["certificates"][0]["certificateId"].as_str()
    );
    assert_eq!(
        published
            .validation_lineage
            .as_ref()
            .and_then(|lineage| lineage.source_lineage_sha256.as_deref()),
        replay["certificates"][0]["sourceLineageSha256"].as_str()
    );
    let strategy_payload = crate::scout_coordinator::strategy_profile_snapshot(
        &serde_json::to_value(&public_snapshot.snapshot).unwrap(),
        strategy::Strategy::LiveMomentum,
    );
    assert_eq!(
        strategy_payload["walk_forward_evidence"][&profile_key],
        serde_json::to_value(published).unwrap()
    );
    let certificate = resolved.body;
    let mut strategy_snapshot = public_snapshot.snapshot.clone();
    strategy_snapshot.profiles = serde_json::from_value(strategy_payload["profiles"].clone())
        .expect("Strategy adapter profile DTOs round-trip");
    strategy_snapshot.scout_parameter_variants =
        serde_json::from_value(strategy_payload["scout_parameter_variants"].clone())
            .expect("Strategy adapter variant DTOs round-trip");
    strategy_snapshot.walk_forward_evidence =
        serde_json::from_value(strategy_payload["walk_forward_evidence"].clone())
            .expect("Strategy adapter certificate DTOs round-trip");
    let restarted_service = crate::service_state(state_path.clone()).unwrap();
    restarted_service.state.lock().await.active_profiles.insert(
        format!("{}:{}", active_profile.symbol, active_profile.strategy),
        active_profile.clone(),
    );
    let restarted_coordinator = crate::scout_coordinator::ScoutCoordinator::new(
        restarted_service.clone(),
        "",
        axum::Router::new(),
    )
    .unwrap();
    let restarted = restarted_coordinator
        .local_route(strategy::ScoutCoordinatorRouteCommand {
            request_id: "producer-certificate-resolve-after-restart".into(),
            strategy: None,
            method: strategy::ScoutWorkerHttpMethod::Get,
            path: format!(
                "/scout-replay/certificate?certificate_id={}",
                certificate["certificateId"].as_str().unwrap()
            ),
            payload: Value::Null,
        })
        .await
        .unwrap();
    assert_eq!(restarted.status, 200);
    assert_eq!(restarted.body, certificate);
    let axum::Json(restarted_snapshot) =
        crate::profiles::get_decision_snapshot(axum::extract::State(restarted_service)).await;
    assert!(
        restarted_snapshot
            .snapshot
            .walk_forward_evidence
            .values()
            .any(|evidence| {
                evidence
                    .validation_lineage
                    .as_ref()
                    .and_then(|lineage| lineage.source_certificate_id.as_deref())
                    == certificate["certificateId"].as_str()
            }),
        "restart snapshot should publish the persisted certificate; keys={:?}",
        restarted_snapshot
            .snapshot
            .walk_forward_evidence
            .keys()
            .collect::<Vec<_>>()
    );
    let mut short_holdout_replay = replay.clone();
    short_holdout_replay["rollingOrigin"]["holdoutStartAtMs"] = json!(at_day(100));
    short_holdout_replay["rollingOrigin"]["holdoutEndAtMs"] = json!(at_day(101));
    assert!(
        build_rolling_origin_certificates(
            &short_holdout_replay,
            &exact_coverage,
            &[active_profile.clone()],
        )
        .is_empty(),
        "the producer must not certify a shortened final holdout"
    );
    let _ = std::fs::remove_file(&state_path);
    let _ = std::fs::remove_file(state_path.with_extension("json-wal"));
    let _ = std::fs::remove_file(state_path.with_extension("json-shm"));
    // Keep the producer fixture's synthetic provenance scoped to this helper's
    // Strategy handoff. The durable Learning certificate remains production-shaped.
    let mut strategy_snapshot = serde_json::to_value(strategy_snapshot).unwrap();
    let evidence_values = strategy_snapshot
        .get_mut("walk_forward_evidence")
        .and_then(Value::as_object_mut)
        .map(|evidence| evidence.values_mut().collect::<Vec<_>>())
        .expect("synthetic Strategy handoff includes walk-forward evidence");
    assert!(
        !evidence_values.is_empty(),
        "synthetic handoff evidence is nonempty"
    );
    for evidence in evidence_values {
        let lineage = evidence
            .get_mut("validationLineage")
            .and_then(Value::as_object_mut)
            .expect("synthetic handoff contains validation lineage");
        let certificate_id = lineage
            .get("sourceCertificateId")
            .and_then(Value::as_str)
            .expect("synthetic handoff contains certificate ID");
        lineage["sourceCertificateId"] = json!(format!(
            "{TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX}{certificate_id}"
        ));
    }
    PersistedCertificateHandoff {
        certificate,
        snapshot: public_snapshot.snapshot,
        strategy_snapshot,
    }
}
