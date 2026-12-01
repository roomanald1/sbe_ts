//! Isolated producer fixtures shared by cross-crate integration tests.

use crate::scout_replay::build_rolling_origin_certificates;
use serde_json::{Value, json};
use std::collections::BTreeSet;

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
    PersistedCertificateHandoff {
        certificate,
        snapshot: public_snapshot.snapshot,
        strategy_snapshot: serde_json::to_value(strategy_snapshot).unwrap(),
    }
}
