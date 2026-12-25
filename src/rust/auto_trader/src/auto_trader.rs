//! AutoTrader implementation, grouped by responsibility in adjacent source files.
//! These include fragments share this module so private state and helpers keep
//! their existing visibility and behavior.

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use strategy::StrategyDecision;
#[cfg(test)]
pub(crate) use strategy::StrategyParameterScoutVariant;
pub use strategy::benchmark_strategy_evaluation;
pub(crate) use strategy::daily::{StrategyDiagnostic, parse_scout_combination};
#[cfg(test)]
pub(crate) use strategy::scout_parameter_specs;
#[cfg(test)]
use strategy::{AbsorptionPressureValue, DepthSignalValue, WindowedSignalValue};
pub(crate) use strategy::{
    DatedCarryCandidate, DatedCarrySettlementSource, FeedbackEvent, Strategy, StrategyParameterKey,
    StrategyParameterProfile, StrategyParameterValue, StrategySignal, confident_win_rate_edge,
    effective_parameter_values, legacy_strategy_parameter_name, signal_strategy_parameters,
    strategy_parameter_key, strategy_parameter_value, strategy_profile_value,
    validate_strategy_parameter_overrides,
};
use tokio::{
    sync::{Mutex, Notify, broadcast},
    task::JoinSet,
    time::{Duration, interval},
};

#[cfg(test)]
pub(crate) async fn enable_learning_app_for_test(
    app: &Router,
    observation_only: bool,
    promotion_approval_mode: &str,
) {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/runtime-control")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "learning_enabled": true,
                        "observation_only": observation_only,
                        "promotion_approval_mode": promotion_approval_mode,
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .expect("Learning test control request completes");
    assert_eq!(response.status(), StatusCode::OK);
}

include!("auto_trader/constants.rs");
include!("auto_trader/market_data.rs");

include!("auto_trader/settings.rs");
include!("auto_trader/structure_policy.rs");
include!("auto_trader/exit_protection_policy.rs");
include!("auto_trader/profile_settings_adapter.rs");
include!("auto_trader/api_types.rs");
include!("auto_trader/dated_carry.rs");
include!("auto_trader/state.rs");
include!("auto_trader/feedback/legacy_learning_compat.rs");
include!("auto_trader/cycle_types.rs");
include!("auto_trader/api/http_api.rs");
include!("auto_trader/workers/mod.rs");
include!("auto_trader/entry/mod.rs");
include!("auto_trader/exits/mod.rs");
include!("auto_trader/hedging/portfolio_hedge_candidates.rs");
include!("auto_trader/hedging/mod.rs");
include!("auto_trader/fills_and_audit.rs");
include!("auto_trader/execution/mod.rs");
include!("auto_trader/diagnostics/mod.rs");
include!("auto_trader/persistence.rs");
include!("auto_trader/execution_benchmarks.rs");

#[cfg(test)]
mod strategy_cleanup_integration_tests {
    use super::*;
    use anyhow::Context;
    use rsocket_rust::prelude::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use std::pin::Pin;

    #[tokio::test]
    async fn observation_only_learning_snapshot_preserves_active_policies() {
        let mut settings = Settings::default();
        settings
            .learned_strategy_size_multipliers
            .insert("live-momentum".into(), 0.75);
        settings
            .contextual_stop_loss_percents
            .insert("BTC-USDT|bullish".into(), 0.6);
        settings.learned_context_thresholds.insert(
            "BTC-USDT|live-momentum".into(),
            strategy::ContextThresholds {
                strength_floor: 0.5,
                exploration_score_floor: 0.4,
                learning_samples: 3,
                positive_rate: Some(0.55),
                scout_outcome_samples: 2,
                scout_outcome_positive_rate: Some(0.5),
                scout_outcome_realized_pnl: 0.0,
            },
        );
        let state = test_state(settings);
        let before = {
            let settings = state.settings.lock().await;
            (
                settings.learned_strategy_size_multipliers.clone(),
                settings.contextual_stop_loss_percents.clone(),
                settings.learned_context_thresholds.clone(),
                settings.learned_profiles.clone(),
                settings.learned_exit_protection_policies.clone(),
                settings.learned_structure_policies.clone(),
                settings.entry_decision_revision(),
            )
        };
        let snapshot: strategy::LearnedProfileSnapshot =
            serde_json::from_value(serde_json::json!({
                "profiles": [],
                "strategy_size_multipliers": {"live-momentum": 0.0},
                "contextual_stop_loss_percents": {"BTC-USDT|bullish": 0.1},
                "context_thresholds": {},
                "exit_protection_policies": [],
                "structure_policies": []
            }))
            .expect("valid learned feedback snapshot");

        super::apply_learning_snapshot_inner(&state, snapshot, false, true).await;

        let settings = state.settings.lock().await;
        assert_eq!(settings.learned_strategy_size_multipliers, before.0);
        assert_eq!(settings.contextual_stop_loss_percents, before.1);
        assert_eq!(settings.learned_context_thresholds, before.2);
        assert_eq!(settings.learned_profiles, before.3);
        assert_eq!(settings.learned_exit_protection_policies, before.4);
        assert_eq!(settings.learned_structure_policies, before.5);
        assert_eq!(settings.entry_decision_revision(), before.6);
        assert_eq!(state.settings_persist_revision.load(Ordering::Relaxed), 0);
    }

    #[derive(Clone)]
    struct DeleteBarrierResponder(Arc<Mutex<Vec<String>>>);

    #[rsocket_rust::async_trait]
    impl RSocket for DeleteBarrierResponder {
        async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }
        async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }
        async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
            let request: crate::service_rpc::RpcRequest =
                serde_json::from_slice(request.data().context("request data missing")?.as_ref())?;
            anyhow::ensure!(request.method == "DELETE", "expected DELETE request");
            let barrier_id = request.path.rsplit('/').next().unwrap_or_default();
            self.0.lock().await.push(barrier_id.to_owned());
            let response = serde_json::json!({"status": 204, "body": null});
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }
        fn request_stream(
            &self,
            _: Payload,
        ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>>
        {
            Box::pin(futures_util::stream::empty())
        }
        fn request_channel(
            &self,
            _: Flux<anyhow::Result<Payload>>,
        ) -> Flux<anyhow::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }
    }

    pub(super) fn test_state(settings: Settings) -> AutoTraderState {
        let audit_tx = AuditQueue::new(
            DECISION_AUDIT_QUEUE_CAPACITY,
            DECISION_AUDIT_QUEUE_MAX_BYTES,
        );
        let execution_audit_tx = AuditQueue::new(
            EXECUTION_AUDIT_QUEUE_CAPACITY,
            EXECUTION_AUDIT_QUEUE_MAX_BYTES,
        );
        let (state_updates, _) = tokio::sync::broadcast::channel(1);
        let path =
            std::env::temp_dir().join(format!("auto-trader-cleanup-{}.json", std::process::id()));
        AutoTraderState {
            #[cfg(any(feature = "benchmark-support", test))]
            benchmark_clock: None,
            #[cfg(test)]
            test_position_management_endpoint: None,
            #[cfg(test)]
            test_paper_exchange_endpoint: None,
            latest_live_strategy_signals: Arc::new(Mutex::new(BTreeMap::new())),
            strategy_diagnostic: Arc::new(std::sync::Mutex::new(Vec::new())),
            latest_strategy_blockers: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            latest_worker_decisions: Arc::new(Mutex::new(BTreeMap::new())),
            latest_worker_diagnostics: Arc::new(Mutex::new(BTreeMap::new())),
            seen_worker_decision_events: Arc::new(Mutex::new(BTreeMap::new())),
            live_worker_attestation_keys: Arc::new(Mutex::new(BTreeMap::new())),
            seen_worker_attestation_nonces: Arc::new(Mutex::new(BTreeMap::new())),
            enabled: Arc::new(AtomicBool::new(true)),
            entries_paused: Arc::new(AtomicBool::new(settings.entries_paused)),
            settings: Arc::new(Mutex::new(settings)),
            activity_snapshot: Arc::new(Mutex::new(None)),
            activity_snapshot_generated_at_ms: Arc::new(AtomicU64::new(0)),
            activity_snapshot_last_attempt_at_ms: Arc::new(AtomicU64::new(0)),
            activity_snapshot_last_failure_at_ms: Arc::new(AtomicU64::new(0)),
            activity_snapshot_failure_count: Arc::new(AtomicU64::new(0)),
            activity_snapshot_last_error: Arc::new(Mutex::new(None)),
            settings_persist_notify: Arc::new(Notify::new()),
            settings_persist_write_lock: Arc::new(Mutex::new(())),
            entry_diagnostic_history_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(
                None,
            )),
            learning_feedback_stats_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(
                None,
            )),
            running_excursion_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(None)),
            settings_persist_revision: Arc::new(AtomicU64::new(0)),
            settings_persist_durable_revision: Arc::new(AtomicU64::new(0)),
            settings_persist_durable_waiters: Arc::new(AtomicU64::new(0)),
            settings_persist_batch_notify: Arc::new(Notify::new()),
            durable_entry_reservation_batch: Arc::new(Mutex::new(Vec::new())),
            durable_entry_reservation_batch_scheduled: Arc::new(AtomicBool::new(false)),
            durable_feedback_event_ids: Arc::new(Mutex::new(BTreeSet::new())),
            state_updates,
            live_profile_updates: tokio::sync::broadcast::channel(1).0,
            settings_persist_timings_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            latest_execution_parameters: Arc::new(Mutex::new(None)),
            capital_allocation_snapshot: Arc::new(Mutex::new(CapitalAllocationSnapshot::default())),
            cycle_lock: Arc::new(Mutex::new(())),
            pending_daily_signals: Arc::new(Mutex::new(BTreeMap::new())),
            daily_signal_notify: Arc::new(Notify::new()),
            pending_live_signals: Arc::new(Mutex::new(BTreeMap::new())),
            live_signal_notify: Arc::new(Notify::new()),
            audit_tx,
            execution_audit_tx,
            audit_health: Arc::new(AtomicU64::new(3)),
            audit_failure_latched: Arc::new(AtomicBool::new(false)),
            gap_summary: Arc::new(std::sync::Mutex::new(GapSummary::default())),
            stale_signal_candidates_total: Arc::new(AtomicU64::new(0)),
            stale_signal_cycles_total: Arc::new(AtomicU64::new(0)),
            insight_processing_ms: Arc::new(Mutex::new(Vec::new())),
            cycle_lock_wait_ms: Arc::new(Mutex::new(BTreeMap::new())),
            cycle_lock_hold_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            cycle_lock_scope_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            settings_path: path.clone(),
            dated_carry: Arc::new(Mutex::new(DatedCarryBook::default())),
            dated_carry_work_lock: Arc::new(Mutex::new(())),
            dated_carry_path: path.with_extension("dated_carry.json"),
        }
    }

    #[tokio::test]
    async fn scout_feedback_flows_through_learning_snapshot_into_live_parameter_api() {
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let learning_path = std::env::temp_dir().join(format!(
            "walk-forward-integration-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let learning_app = learning::router(learning_path.clone()).unwrap();
        super::enable_learning_app_for_test(&learning_app, false, "automatic").await;
        let strategy = Strategy::LiveMomentum;
        let symbol = "BTC-USDT";
        let specs = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| strategy::ParameterSpec {
                key: spec.key.as_str().to_owned(),
                label: spec.label.to_owned(),
                default: spec.default,
                min: spec.min,
                max: spec.max,
                step: spec.step,
                unit: spec.unit.to_owned(),
                learning_direction: spec.learning_direction,
            })
            .collect::<Vec<_>>();
        let parameters = specs
            .iter()
            .map(|spec| (spec.key.clone(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile_id = strategy::profile_id(symbol, strategy.as_str(), &parameters);
        let event = FeedbackEvent::ScoutOutcome {
            event_id: "walk-forward-integration-scout-1".into(),
            observed_at_ms: current_time_ms(),
            source_insight_event_id: None,
            learning_context: Some("scout:BTC:trade".into()),
            market_regime: Some("trend".into()),
            symbol: symbol.into(),
            strategy: strategy.as_str().into(),
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            profile_id: profile_id.clone(),
            parameters: parameters.clone(),
            baseline_parameters: BTreeMap::new(),
            comparison: strategy::ScoutComparisonMetadata::Independent,
            specs,
            net_return_percent: 0.25,
            structure_attribution: None,
            structure_observation: None,
            structure_observation_disposition: None,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            executable_arm_evidence: None,
        };
        let feedback_response = learning_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/feedback")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&event).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(feedback_response.status(), axum::http::StatusCode::OK);

        let snapshot_response = learning_app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/decision-snapshot")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(snapshot_response.status(), axum::http::StatusCode::OK);
        let mut snapshot = serde_json::from_slice::<strategy::LearnedProfileSnapshot>(
            &snapshot_response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes(),
        )
        .unwrap();
        assert_eq!(
            snapshot.walk_forward_evidence[&format!("{symbol}|{}", strategy.as_str())].sample_count,
            1
        );
        let exact_regime_key = format!("{profile_id}|regime:trend");
        assert_eq!(
            snapshot.walk_forward_evidence[&exact_regime_key].sample_count,
            1
        );
        let selected_profile_id = profile_id.clone();
        let selected_profile_version = 1;
        snapshot.profiles.push(strategy::StrategyProfile {
            profile_id: selected_profile_id.clone(),
            version: selected_profile_version,
            symbol: symbol.to_owned(),
            strategy: strategy.as_str().to_owned(),
            parameters,
            learning_samples: 1,
            positive_samples: 1,
            realized_pnl: 0.25,
        });
        snapshot
            .exit_policy_assessments
            .push(strategy::LearnedExitPolicyAssessment {
                symbol: symbol.to_owned(),
                strategy: strategy.as_str().to_owned(),
                profile_id: Some(selected_profile_id.clone()),
                profile_version: Some(selected_profile_version),
                stop_loss_percent: Some(0.42),
                take_profit_percent: Some(0.71),
                activation_percent: None,
                giveback_percent: None,
                minimum_lock_percent: None,
                maximum_holding_duration_ms: Some(3 * 86_400_000),
                trailing_activation_percent: Some(0.45),
                trailing_distance_percent: Some(0.20),
                breakeven_activation_percent: Some(0.30),
                sample_count: 40,
                training_count: 30,
                validation_count: 10,
                as_of_ms: current_time_ms(),
                status: "metrics_blocked".to_owned(),
                metrics: strategy::ExitPolicyMetricReport {
                    promotion_eligible: false,
                    promotion_blockers: vec!["independent_reconciliation_unavailable".to_owned()],
                    ..strategy::ExitPolicyMetricReport::default()
                },
            });
        snapshot
            .exit_protection_policies
            .push(strategy::LearnedExitProtectionPolicy {
                symbol: symbol.to_owned(),
                strategy: strategy.as_str().to_owned(),
                profile_id: Some(selected_profile_id.clone()),
                profile_version: Some(selected_profile_version),
                stop_loss_percent: Some(0.42),
                take_profit_percent: Some(0.71),
                maximum_holding_duration_ms: None,
                trailing_activation_percent: Some(0.45),
                trailing_distance_percent: Some(0.20),
                breakeven_activation_percent: Some(0.30),
                activation_percent: 0.2,
                giveback_percent: 0.1,
                minimum_lock_percent: 0.05,
                sample_count: 40,
                training_count: 30,
                validation_count: 10,
                baseline_validation_mean_percent: 0.10,
                selected_validation_mean_percent: 0.15,
                validation_gain_percent: 0.05,
                validation_positive_rate: 0.7,
                validation_negative_difference_rate: 0.2,
                validation_tenth_percentile_difference_percent: -0.10,
                validation_worst_difference_percent: -0.25,
                as_of_ms: current_time_ms(),
            });

        let state = test_state(Settings::default());
        {
            let mut settings = state.settings.lock().await;
            settings.learning_enabled = true;
            settings.learning_observation_only = false;
            settings.promotion_approval_mode = "automatic".into();
        }
        let socket_api = AutoTraderSocketApi {
            state: state.clone(),
        };
        socket_api.apply_learning_snapshot(snapshot).await;
        let live_profile_set = socket_api
            .live_profile_sets()
            .await
            .into_iter()
            .find(|set| set.strategy == strategy)
            .expect("AutoTrader publishes the sampled strategy profile set");
        let live_profile = live_profile_set
            .profiles
            .iter()
            .find(|profile| profile.profile_symbol == symbol)
            .expect("AutoTrader live profile adapter retains the sampled symbol");
        let live_evidence = live_profile
            .walk_forward_evidence
            .as_ref()
            .expect("public Learning snapshot evidence reaches AutoTrader live profile");
        assert_eq!(live_evidence.sample_count, 1);
        assert_eq!(live_evidence.evidence_contract_version, 3);
        assert_eq!(
            live_evidence.history_coverage,
            strategy::StrategyWalkForwardCoverage::Partial
        );
        assert_eq!(
            live_evidence.independence_status,
            strategy::StrategyWalkForwardValidationStatus::NotValidated
        );
        let Json(daily_scan) = get_daily_strategy_parameters(State(state.clone())).await;
        assert!(
            daily_scan
                .strategy_profiles
                .iter()
                .all(|profile| profile.strategy != strategy.as_str())
        );
        assert!(
            state
                .settings
                .lock()
                .await
                .learned_walk_forward_evidence
                .contains_key(&exact_regime_key)
        );
        let Json(response) = get_decision_parameters(State(state.clone())).await;
        assert_eq!(response.exit_policy_assessments.len(), 1);
        assert_eq!(response.exit_policy_assessments[0].symbol, symbol);
        assert_eq!(
            response.exit_policy_assessments[0].profile_id.as_deref(),
            Some(selected_profile_id.as_str())
        );
        assert_eq!(
            response.exit_policy_assessments[0].profile_version,
            Some(selected_profile_version)
        );
        assert_eq!(
            response.exit_policy_assessments[0].status,
            "metrics_blocked"
        );
        assert_eq!(
            response.exit_policy_assessments[0].maximum_holding_duration_ms,
            Some(3 * 86_400_000)
        );
        assert_eq!(
            response.exit_policy_assessments[0]
                .metrics
                .promotion_blockers,
            ["independent_reconciliation_unavailable"]
        );
        let Json(compact_response) = get_compact_decision_parameters(State(state.clone())).await;
        assert_eq!(compact_response.exit_policy_assessments.len(), 1);
        assert_eq!(compact_response.exit_policy_assessments[0].symbol, symbol);
        assert_eq!(response.exit_protection_policies.len(), 1);
        assert_eq!(
            response.exit_protection_policies[0].profile_id,
            Some(selected_profile_id.clone())
        );
        assert_eq!(compact_response.exit_protection_policies.len(), 1);
        let profile = response
            .strategy_profiles
            .iter()
            .find(|profile| profile.symbol == symbol && profile.strategy == strategy.as_str())
            .expect("live parameter API includes the sampled live strategy");
        assert_eq!(
            profile.profile_id.as_deref(),
            Some(selected_profile_id.as_str())
        );
        assert_eq!(profile.profile_version, Some(selected_profile_version));
        let api_profile = serde_json::to_value(profile).unwrap();
        assert_eq!(
            api_profile["walk_forward_evidence"]["sampleCount"],
            serde_json::json!(1)
        );
        let evidence = profile
            .walk_forward_evidence
            .as_ref()
            .expect("AutoTrader exposes Learning walk-forward evidence");
        assert_eq!(evidence.sample_count, 1);
        assert_eq!(evidence.positive_net_rate, Some(1.0));
        assert_eq!(evidence.average_net_return_percent, Some(0.25));
        assert_eq!(
            evidence.history_coverage,
            strategy::StrategyWalkForwardCoverage::Partial
        );
        assert_eq!(
            evidence.cost_coverage,
            strategy::StrategyWalkForwardCoverage::Unknown
        );
        assert_eq!(
            evidence.final_holdout_status,
            strategy::StrategyWalkForwardValidationStatus::NotValidated
        );
        assert_eq!(
            evidence.independence_status,
            strategy::StrategyWalkForwardValidationStatus::NotValidated
        );
        let mut strict_candidate = strategy::StrategyMarketSignal {
            symbol: symbol.to_owned(),
            direction: "bullish".to_owned(),
            strength: 0.8,
            timestamp: current_time_ms(),
            strategy: Some(strategy.as_str().to_owned()),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        strict_candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86_400.0
            },
            "strategy_walk_forward": live_evidence
        }));
        let readiness = profile_evidence_readiness(
            symbol,
            strategy,
            &signal_strategy_parameters(&strict_candidate),
            Some(live_evidence),
            current_time_ms(),
        );
        for blocker in [
            "oos_estimator_not_approved",
            "oos_folds_unavailable",
            "oos_validation_lineage_incomplete_or_invalid",
            "history_coverage_incomplete_or_unknown",
            "cost_coverage_incomplete_or_unknown",
            "search_family_coverage_incomplete_or_unknown",
            "final_holdout_not_validated",
            "independence_not_validated",
        ] {
            assert!(
                readiness
                    .promotion_blockers
                    .iter()
                    .any(|value| value == blocker)
            );
        }
        assert_eq!(
            validated_strategy_entry_edge_at(&strict_candidate, strategy, current_time_ms())
                .unwrap_err(),
            "walk_forward_insufficient_samples: 1 outcomes; requires at least 3"
        );
        assert!(
            profile.walk_forward_evidence_by_regime.is_empty(),
            "unvalidated v2 aggregates remain profile-level diagnostics and do not publish exact regime/direction strict evidence"
        );

        let _ = std::fs::remove_file(&learning_path);
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-shm"));
    }

    pub(super) fn order(strategy: &str, timestamp: u64) -> TraderOrder {
        TraderOrder {
            timestamp,
            triggered_at: None,
            symbol: "BTC-USDT".into(),
            side: "sell".into(),
            order_type: "stop-market".into(),
            purpose: "stop-loss".into(),
            exploratory: false,
            strategy: Some(strategy.into()),
            decision_id: None,
            revalidation_snapshot: None,
            strength: 0.0,
            ioc_fallback_for: None,
            quantity: 1.0,
            filled_quantity: 0.0,
            fill_rate: 0.0,
            average_price: None,
            fees_paid: 0.0,
            reserved_notional: 0.0,
            execution_order_id: None,
            processed_fill_trade_ids: Vec::new(),
            learning_context: None,
            book_bid_depth_10bps: None,
            book_ask_depth_10bps: None,
            book_depth_imbalance_10bps: None,
            estimated_sweep_bps: None,
            estimated_ioc_all_in_bps: None,
            decision_bid: None,
            decision_ask: None,
            decision_mid: None,
            decision_mark: None,
            submitted_limit_price: None,
            target_price: None,
            horizon_take_profit_percent: None,
            limit_to_mid_bps: None,
            limit_to_crossing_quote_bps: None,
            expires_at: None,
            failure_reason: None,
            stage_timings_ms: BTreeMap::new(),
            status: "armed".into(),
            realized_pnl: 0.0,
            strategy_realized_pnl: None,
            strategy_realized_pnl_today: None,
            strategy_realized_pnl_day: None,
        }
    }

    #[tokio::test]
    async fn every_registered_strategy_cancels_its_protective_orders_on_exit() {
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let endpoint = format!("ws://{address}");
        let responder = DeleteBarrierResponder(Arc::clone(&deleted));
        let server = tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(responder.clone()))))
                .serve()
                .await
                .unwrap();
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let state = test_state(Settings::default());

        for (index, strategy) in Strategy::all().enumerate() {
            let strategy_name = strategy.as_str();
            let barrier_id = format!("barrier-{index}");
            let timestamp = 10_000 + index as u64;
            {
                let mut settings = state.settings.lock().await;
                let stop = ProtectiveStop {
                    barrier_id: barrier_id.clone(),
                    strategy: strategy_name.into(),
                    order_timestamp: timestamp,
                    quantity: 1.0,
                    processed_quantity: 0.0,
                    processed_notional: 0.0,
                    processed_fee: 0.0,
                };
                let mut position = TraderPosition {
                    quantity: 1.0,
                    ..TraderPosition::default()
                };
                position.protective_stops.push(stop.clone());
                settings
                    .positions
                    .insert("BTC-USDT".into(), position.clone());
                settings.strategy_positions.insert(
                    "BTC-USDT".into(),
                    BTreeMap::from([(strategy_name.into(), position)]),
                );
                settings.orders.push(order(strategy_name, timestamp));
            }

            assert!(
                cancel_protective_stops_at(
                    Some(&endpoint),
                    &state,
                    "BTC-USDT",
                    Some(strategy_name)
                )
                .await
                .unwrap(),
                "{strategy_name}"
            );

            let settings = state.settings.lock().await;
            assert!(
                settings.positions["BTC-USDT"].protective_stops.is_empty(),
                "aggregate stop retained for {strategy_name}"
            );
            assert!(
                settings.strategy_positions["BTC-USDT"][strategy_name]
                    .protective_stops
                    .is_empty(),
                "strategy stop retained for {strategy_name}"
            );
            assert_eq!(
                settings.orders.last().unwrap().status,
                "cancelled",
                "local order remained active for {strategy_name}"
            );
            drop(settings);
        }

        server.abort();
        let deleted = deleted.lock().await;
        assert_eq!(
            deleted.len(),
            Strategy::all().count(),
            "not every strategy barrier reached Position Manager"
        );
        assert_eq!(
            deleted.iter().collect::<BTreeSet<_>>().len(),
            deleted.len(),
            "a strategy barrier was canceled more than once"
        );
    }

    #[tokio::test]
    async fn typed_live_decision_socket_uses_service_owned_state_and_push_profiles() {
        let strategy = Strategy::LiveMomentum;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = strategy::LiveStrategyProfile {
            profile_id: strategy::profile_id("BTC-USDT", strategy.as_str(), &parameters),
            profile_symbol: "BTC-USDT".into(),
            version: 7,
            parameters: parameters.clone(),
            walk_forward_evidence: None,
            market_regime: None,
            market_state_key: None,
            walk_forward_evidence_by_regime: Default::default(),
        };
        let first_spec = &strategy.parameter_specs()[0];
        let mut second_parameters = parameters.clone();
        let second_value = if (first_spec.default - first_spec.min).abs() > f64::EPSILON {
            first_spec.min
        } else {
            first_spec.max
        };
        second_parameters.insert(first_spec.key.as_str().to_owned(), second_value);
        let second_profile = strategy::LiveStrategyProfile {
            profile_id: strategy::profile_id("BTC-USDT", strategy.as_str(), &second_parameters),
            profile_symbol: "BTC-USDT".into(),
            version: 8,
            parameters: second_parameters.clone(),
            walk_forward_evidence: None,
            market_regime: None,
            market_state_key: None,
            walk_forward_evidence_by_regime: Default::default(),
        };
        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.active_live_strategy_profiles.insert(
            strategy.as_str().to_owned(),
            vec![profile.clone(), second_profile.clone()],
        );
        let state = test_state(settings);
        const ATTESTATION_KEY: &str = "test-live-worker-secret-key-32-bytes!";
        state
            .live_worker_attestation_keys
            .lock()
            .await
            .insert(strategy.as_str().to_owned(), ATTESTATION_KEY.to_owned());
        let socket_api = AutoTraderSocketApi {
            state: state.clone(),
        };

        let profile_sets = socket_api.live_profile_sets().await;
        let profile_set = profile_sets
            .iter()
            .find(|set| set.strategy == strategy)
            .expect("AutoTrader publishes a set for each live worker");
        assert!(profile_set.enabled);
        assert_eq!(profile_set.profiles.len(), 2);
        assert!(
            profile_set
                .profiles
                .iter()
                .any(|configured| configured.profile_id == profile.profile_id)
        );
        assert!(
            profile_set
                .profiles
                .iter()
                .any(|configured| configured.profile_id == second_profile.profile_id)
        );

        let timestamp = current_time_ms();
        let mut signal = strategy::StrategyMarketSignal::default();
        signal.symbol = "BTC-USDT".into();
        signal.strategy = Some(strategy.as_str().into());
        signal.timestamp = timestamp;
        signal.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": parameters,
            "learning_profile_id": profile.profile_id,
            "learning_profile_symbol": profile.profile_symbol,
            "learning_profile_version": profile.version,
        }));
        let first_report = strategy::LiveStrategyDecisionReport {
            contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "socket-decision-test".into(),
            event_identity_version: 0,
            episode_id: String::new(),
            strategy,
            symbol: "BTC-USDT".into(),
            profile_id: profile.profile_id.clone(),
            profile_version: profile.version,
            parameter_hash: profile.profile_id.clone(),
            event_time_ms: timestamp,
            decision: strategy::LiveStrategyDecision::Reject,
            reason: Some("test rejection".into()),
            walk_forward_evidence: None,
            structure_evidence: None,
            signal,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let forged_envelope = strategy::AuthenticatedLiveStrategyDecision::sign(
            strategy,
            b"unauthorised-internal-peer-secret-key",
            timestamp,
            "forged-worker-1234567890".into(),
            first_report.clone(),
        )
        .unwrap();
        let forged_status = socket_api
            .report_authenticated_decision(forged_envelope)
            .await
            .unwrap_err();
        assert_eq!(forged_status.0, axum::http::StatusCode::UNAUTHORIZED);
        let mut stale_profile_report = first_report.clone();
        stale_profile_report.profile_version += 1;
        let stale_profile = strategy::AuthenticatedLiveStrategyDecision::sign(
            strategy,
            ATTESTATION_KEY.as_bytes(),
            timestamp,
            "test-worker-1234567890-stale-profile".into(),
            stale_profile_report,
        )
        .unwrap();
        let stale_profile_status = socket_api
            .report_authenticated_decision(stale_profile)
            .await
            .unwrap_err();
        assert_eq!(stale_profile_status.0, axum::http::StatusCode::CONFLICT);
        assert!(state.latest_worker_decisions.lock().await.is_empty());
        let first_envelope = strategy::AuthenticatedLiveStrategyDecision::sign(
            strategy,
            ATTESTATION_KEY.as_bytes(),
            timestamp,
            "test-worker-1234567890-first".into(),
            first_report.clone(),
        )
        .unwrap();
        let status = socket_api
            .report_authenticated_decision(first_envelope.clone())
            .await
            .unwrap();
        assert_eq!(status, axum::http::StatusCode::ACCEPTED.as_u16());
        let replay_status = socket_api
            .report_authenticated_decision(first_envelope)
            .await
            .unwrap_err();
        assert_eq!(replay_status.0, axum::http::StatusCode::CONFLICT);
        assert_eq!(state.latest_worker_decisions.lock().await.len(), 1);
        let mut second_signal = strategy::StrategyMarketSignal::default();
        second_signal.symbol = "BTC-USDT".into();
        second_signal.strategy = Some(strategy.as_str().into());
        second_signal.timestamp = timestamp;
        second_signal.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": second_parameters,
            "learning_profile_id": second_profile.profile_id,
            "learning_profile_symbol": second_profile.profile_symbol,
            "learning_profile_version": second_profile.version,
        }));
        let second_report = strategy::LiveStrategyDecisionReport {
            contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "socket-decision-test".into(),
            event_identity_version: 0,
            episode_id: String::new(),
            strategy,
            symbol: "BTC-USDT".into(),
            profile_id: second_profile.profile_id.clone(),
            profile_version: second_profile.version,
            parameter_hash: second_profile.profile_id.clone(),
            event_time_ms: timestamp,
            decision: strategy::LiveStrategyDecision::Reject,
            reason: Some("second profile rejection".into()),
            walk_forward_evidence: None,
            structure_evidence: None,
            signal: second_signal,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let second_envelope = strategy::AuthenticatedLiveStrategyDecision::sign(
            strategy,
            ATTESTATION_KEY.as_bytes(),
            timestamp,
            "test-worker-1234567890-second".into(),
            second_report,
        )
        .unwrap();
        let second_status = socket_api
            .report_authenticated_decision(second_envelope)
            .await
            .unwrap();
        assert_eq!(second_status, axum::http::StatusCode::ACCEPTED.as_u16());
        let decisions = state.latest_worker_decisions.lock().await;
        assert_eq!(decisions.len(), 2);
        assert!(decisions.contains_key(&(
            "BTC-USDT".into(),
            strategy.as_str().into(),
            profile.profile_id.clone(),
        )));
        assert!(decisions.contains_key(&(
            "BTC-USDT".into(),
            strategy.as_str().into(),
            second_profile.profile_id.clone(),
        )));
        drop(decisions);
        let diagnostic_status = socket_api
            .report_worker_diagnostic(strategy::LiveStrategyWorkerDiagnostic {
                contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: "socket-worker-skip-test".into(),
                strategy,
                symbol: "BTC-USDT".into(),
                profile_id: Some(second_profile.profile_id.clone()),
                event_time_ms: timestamp + 1,
                reason: "Feature preparation skipped this profile".into(),
            })
            .await
            .unwrap();
        assert_eq!(diagnostic_status, axum::http::StatusCode::ACCEPTED.as_u16());
        assert!(state.latest_worker_diagnostics.lock().await.contains_key(&(
            "BTC-USDT".into(),
            strategy.as_str().into(),
            second_profile.profile_id,
        )));
    }
}

#[cfg(test)]
mod exit_timing_learning_path_integration_tests {
    use super::*;
    use anyhow::Context;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use rsocket_rust::prelude::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use std::pin::Pin;
    use tower::ServiceExt;

    const TRADE_ID: &str = "autotrader:v1:trade:integration-1";
    const EVENT_ID: &str = "exit-timing:autotrader:v1:trade:integration-1";
    const PROFILE_ID: &str = "profile-exit-path-integration";
    const PATH_EPOCH: &str = "path-epoch-integration-1";
    const HORIZON: u64 = 30 * 60 * 1_000;
    const PAGE_ROWS: usize = 500;

    struct AutoTraderUrlGuard(Option<String>);

    impl AutoTraderUrlGuard {
        fn set(value: String) -> Self {
            let previous = std::env::var("AUTO_TRADER_RSOCKET_URL").ok();
            unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", value) };
            Self(previous)
        }
    }

    impl Drop for AutoTraderUrlGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", value) },
                None => unsafe { std::env::remove_var("AUTO_TRADER_RSOCKET_URL") },
            }
        }
    }

    #[derive(Clone)]
    struct DurablePathResponder {
        exit_at_ms: u64,
    }

    #[rsocket_rust::async_trait]
    impl RSocket for DurablePathResponder {
        async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
            let exit_at_ms = self.exit_at_ms;
            let request: strategy::ScoutCoordinatorRequest =
                serde_json::from_slice(request.data().context("request data missing")?.as_ref())?;
            let strategy::ScoutCoordinatorRequest::WorkerRoute(request) = request else {
                anyhow::bail!("expected a worker-route request");
            };
            anyhow::ensure!(
                request.method == strategy::ScoutWorkerHttpMethod::Get,
                "expected path GET"
            );
            anyhow::ensure!(
                request
                    .path
                    .contains("trade_id=autotrader%3Av1%3Atrade%3Aintegration-1"),
                "unexpected trade identity request"
            );
            let post = request.path.contains("scope=post_exit");
            if post {
                anyhow::ensure!(
                    request
                        .path
                        .contains("event_id=exit-timing%3Aautotrader%3Av1%3Atrade%3Aintegration-1"),
                    "unexpected post-exit event identity request"
                );
            }
            let scope = if post { "post_exit" } else { "pre_exit" };
            let event_id = if post { Some(EVENT_ID) } else { None };
            let times = if post {
                (1..=30)
                    .map(|minute| exit_at_ms + 60_000 + minute * 60_000)
                    .collect::<Vec<_>>()
            } else {
                (0..=HORIZON / 1_000)
                    .map(|second| exit_at_ms - HORIZON + second * 1_000)
                    .collect::<Vec<_>>()
            };
            let sequence_offset = if post { HORIZON / 1_000 + 2 } else { 1 };
            let fee_event = serde_json::json!({
                "schema_version":"paper_exchange_financial_evidence:v1","event_type":"fee_schedule",
                "event_id":"paper-fee-schedule:fee-v1:1:BTC-USDT","source_system":"paper_exchange_simulator_configuration",
                "source_epoch":"fee-epoch-1","source_cursor":1,"source_record_id":"configured-fee-schedule:fee-v1:1:BTC-USDT",
                "source_timestamp_utc_ms":exit_at_ms-HORIZON,"fee_schedule_id":"fee-v1","fee_schedule_version":"1",
                "symbol":"BTC-USDT","effective_from_utc_ms":exit_at_ms-HORIZON,"effective_to_utc_ms":null,"maker_rate":0.001,"taker_rate":0.001
            });
            let all_samples = times
                .iter()
                .enumerate()
                .map(|(index, timestamp)| {
                    let sequence = sequence_offset + index as u64;
                    let sample = serde_json::json!({
                        "timestamp":timestamp,"bid":99.99,"ask":100.01,"mid":100.0,
                        "epoch":PATH_EPOCH,"sequence":sequence,"source_updated_at_ms":timestamp,
                        "source_fresh":true,"freshness_contract_version":1,"freshness_max_age_ms":5_000,
                        "symbol_freshness":{"contract_version":1,"scope":"symbol","state":"fresh","max_age_ms":5_000},
                        "quote_source_system":"paper_exchange.market_data_cache","quote_source_epoch":"quote-epoch-1",
                        "quote_source_cursor":sequence,"quote_source_record_id":format!("quote-{sequence}"),
                        "fee_schedule_reference":{
                            "status":"matched","quote_timestamp_ms":timestamp,"symbol":"BTC-USDT",
                            "fee_schedule_id":"fee-v1","fee_schedule_version":"1","exit_order_class":"taker",
                            "applied_rate":0.001,"fee_currency":"USDT","fee_currency_conversion":null,
                            "schedule_event_id":"paper-fee-schedule:fee-v1:1:BTC-USDT"
                        }
                    });
                    serde_json::json!({"cursor":sequence,"path_epoch":PATH_EPOCH,"sequence":sequence,"timestamp_ms":timestamp,"sample":sample})
                })
                .collect::<Vec<_>>();
            let (after_timestamp, after_cursor) = request
                .path
                .split_once('?')
                .and_then(|(_, query)| {
                    let fields = query
                        .split('&')
                        .filter_map(|field| field.split_once('='))
                        .collect::<std::collections::BTreeMap<_, _>>();
                    Some((
                        fields.get("after_timestamp_ms")?.parse::<u64>().ok()?,
                        fields.get("after_cursor")?.parse::<u64>().ok()?,
                    ))
                })
                .unwrap_or_default();
            let start_index = if after_timestamp == 0 && after_cursor == 0 {
                0
            } else {
                all_samples.partition_point(|row| {
                    (
                        row["timestamp_ms"].as_u64().unwrap_or_default(),
                        row["cursor"].as_u64().unwrap_or_default(),
                    ) <= (after_timestamp, after_cursor)
                })
            };
            let page_end = start_index.saturating_add(PAGE_ROWS).min(all_samples.len());
            let samples = all_samples[start_index..page_end].to_vec();
            let has_more = page_end < all_samples.len();
            let page_last = samples.last().expect("non-empty bounded path page");
            let page_next_timestamp = page_last["timestamp_ms"].as_u64().unwrap();
            let page_next_cursor = page_last["cursor"].as_u64().unwrap();
            let segment = serde_json::json!({
                "path_epoch":PATH_EPOCH,
                "sample_count":all_samples.len(),
                "first_timestamp_ms":times[0],
                "last_timestamp_ms":*times.last().unwrap(),
                "maximum_gap_ms":if post { 60_000 } else { 1_000 },
                "maximum_observed_gap_ms":if post { 60_000 } else { 1_000 },
                "sampling_interval_ms":if post { 60_000 } else { 1_000 },
                "complete":true
            });
            let body = if post {
                serde_json::json!({
                    "schema_version":1,"scope":scope,"trade_id":TRADE_ID,"event_id":event_id,
                    "storage_trade_id":TRADE_ID,"storage_identity_status":"canonical",
                    "total_sample_count":all_samples.len(),"samples":samples,"has_more":has_more,
                    "fee_schedule_events":[fee_event],
                    "next_timestamp_ms":if has_more { serde_json::json!(page_next_timestamp) } else { serde_json::Value::Null },
                    "next_cursor":if has_more { serde_json::json!(page_next_cursor) } else { serde_json::Value::Null },
                    "coverage":{"complete":true,"sample_count":all_samples.len(),"status":"complete","segments":[segment]}
                })
            } else {
                serde_json::json!({
                    "schema_version":1,"scope":scope,"trade_id":TRADE_ID,
                    "storage_trade_id":TRADE_ID,"storage_identity_status":"canonical",
                    "total_sample_count":all_samples.len(),"samples":samples,"has_more":has_more,
                    "fee_schedule_events":[fee_event],
                    "next_timestamp_ms":if has_more { serde_json::json!(page_next_timestamp) } else { serde_json::Value::Null },
                    "next_cursor":if has_more { serde_json::json!(page_next_cursor) } else { serde_json::Value::Null },
                    "history_complete":true,"coverage_status":"complete","segments":[segment],
                    "horizon_coverage":[{"horizon":"fine_0_30m","complete":true,"sample_count":all_samples.len(),"first_timestamp_ms":times[0],"last_timestamp_ms":*times.last().unwrap(),"maximum_gap_ms":1_000},{"horizon":"coarse_after_30m","complete":true,"sample_count":0}]
                })
            };
            let response = strategy::ScoutCoordinatorResponse::WorkerRoute(
                strategy::ScoutCoordinatorRouteResult {
                    request_id: request.request_id,
                    status: 200,
                    body,
                },
            );
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }

        fn request_stream(
            &self,
            _: Payload,
        ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>>
        {
            Box::pin(futures_util::stream::empty())
        }

        fn request_channel(
            &self,
            _: Flux<anyhow::Result<Payload>>,
        ) -> Flux<anyhow::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }
    }

    #[tokio::test]
    async fn compact_exit_observation_is_durably_hydrated_into_exact_profile_assessment() {
        let _env_guard = EXIT_PATH_ENV_LOCK.lock().await;
        let exit_at_ms = current_time_ms().saturating_sub(HORIZON + 60_000);
        let learning_path = std::env::temp_dir().join(format!(
            "exit-path-link-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let responder = DurablePathResponder { exit_at_ms };
        let server = tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(responder.clone()))))
                .serve()
                .await
                .unwrap();
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _url_guard = AutoTraderUrlGuard::set(format!("ws://{address}"));
        // ScoutCoordinator captures service URLs while the router is built.
        // Keep the app declared after the guard so it drops before restoration.
        let learning_app = learning::router(learning_path.clone()).unwrap();

        let profile = serde_json::json!({
            "profile":{"profile_id":PROFILE_ID,"version":7,"symbol":"BTC-USDT","strategy":"live-momentum","parameters":{"take_profit_percent":0.8}},
            "specs":[{"key":"take_profit_percent","label":"Take profit","default":0.8,"min":0.1,"max":1.5,"step":0.1,"unit":"%","learning_direction":1.0}]
        });
        let registered = learning_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/profiles")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&profile).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(registered.status(), axum::http::StatusCode::ACCEPTED);

        let entry_context = serde_json::json!({
            "average_price":100.0,"quantity":1.0,"fees":0.01,"timestamp_ms":exit_at_ms-HORIZON,
            "entry_fill_costs_complete":true,"entry_fill_ids":["entry-fill-1"],"entry_fee_currencies":["USDT"],
            "entry_fill_links":[{"fill_id":"entry-fill-1","fee_known":true,"fee_amount":-0.01,"fee_currency":"USDT","timestamp_ms":exit_at_ms-HORIZON,"quantity":1.0,"execution_price":100.0,"paper_exchange_fee_amount":-0.01,"paper_exchange_fee_currency":"USDT","paper_exchange_fee_schedule_id":"fee-v1","paper_exchange_fee_schedule_version":"1","paper_exchange_fee_order_class":"taker"}],
            "initial_entry_notional":100.0,"initial_risk_reference":{"schema_version":1,"status":"complete","quote_amount":0.5,"quote_currency":"USDT","fill_ids":["entry-fill-1"]},
            "strategy_decision":{"learning_profile_id":PROFILE_ID,"learning_profile_version":7}
        });
        let exit_fill_evidence = serde_json::json!({"fees_complete":true,"fills":[{"fee_amount":-0.1,"fee_currency":"USDT","paper_exchange_fee_amount":-0.1,"paper_exchange_fee_currency":"USDT","paper_exchange_fee_schedule_id":"fee-v1","paper_exchange_fee_schedule_version":"1","paper_exchange_fee_order_class":"taker"}]});
        let realized_r_evidence = serde_json::json!({"schema_version":1,"status":"complete","fee_coverage_complete":true,"initial_risk_quote_amount":0.5,"quote_currency":"USDT","expected_quote_currency":"USDT","initial_risk_fill_ids":["entry-fill-1"]});
        let baseline_decision = serde_json::json!({"strategy_parameters":{"profit_protection_activation_percent":0.15,"profit_protection_giveback_percent":0.1,"profit_protection_minimum_lock_percent":0.05}});
        let fee_schedule = serde_json::json!({"fee_schedule_id":"fee-v1","fee_schedule_version":"1","effective_from_utc_ms":exit_at_ms-HORIZON,"effective_to_utc_ms":null,"taker_rate":0.001,"maker_rate":0.001,"source_schema_version":"paper_exchange_financial_evidence:v1","source_system":"paper_exchange_simulator_configuration","symbol":"BTC-USDT","source_event_id":"paper-fee-schedule:fee-v1:1:BTC-USDT","source_epoch":"fee-epoch-1","source_cursor":1,"source_record_id":"configured-fee-schedule:fee-v1:1:BTC-USDT","source_timestamp_utc_ms":exit_at_ms-HORIZON});
        let fee_attribution = serde_json::json!({"schema_version":1,"fee_schedules":[fee_schedule],"exit_fee_schedule_ref":{"timestamp_ms":exit_at_ms,"fee_schedule_id":"fee-v1","fee_schedule_version":"1","exit_order_class":"taker","applied_rate":0.001,"fee_currency":"USDT","fee_currency_conversion":null},"quote_observations":[]});
        let path = (1..=30).map(|minute| serde_json::json!({"timestamp":exit_at_ms + 60_000 + minute * 60_000,"bid":99.99,"ask":100.01})).collect::<Vec<_>>();
        let inline_pre_path = serde_json::json!([{"timestamp":exit_at_ms-60_000,"bid":99.99,"ask":100.01},{"timestamp":exit_at_ms,"bid":99.99,"ask":100.01}]);
        let mut event = serde_json::json!({
            "event_id":EVENT_ID,"trade_id":TRADE_ID,"decision_id":"decision-integration-1","symbol":"BTC-USDT","strategy":"live-momentum","reason":"profit-protection",
            "exit_timestamp_ms":exit_at_ms,"observed_at_ms":exit_at_ms+HORIZON+60_000,"horizon_ms":HORIZON,"side":"sell","direction":1.0,"exit_price":100.0,"exit_return_percent":0.1,"post_exit_return_percent":0.0,"missed_return_percent":0.0,
            "effective_stop_loss_percent":0.5,"effective_take_profit_percent":0.8,"entry_context":entry_context,"exit_fill_evidence":exit_fill_evidence,"realized_r_evidence":realized_r_evidence,
            "independent_reconciliation":{"status":"reconciled","source":"paper_exchange_execution_ledger","evidence_epoch_id":"fixture-epoch"},
            "pre_exit_price_path_evidence":{"active_path_epoch":PATH_EPOCH,"complete":true,"identity_complete":true,"total_sample_count":HORIZON/1_000+1},"price_path_evidence":{"complete":true},
            "pre_exit_price_path":inline_pre_path,"price_path":path,"strategy_decision":baseline_decision,"exit_parameter_provenance":{"profile_id":PROFILE_ID,"profile_version":7},
            "counterfactual_exit_fee_rate":0.001,"counterfactual_exit_fee_attribution":fee_attribution
        });
        event["canonical_lifecycle_identity"] =
            serde_json::json!({"schema_version":1,"trade_id":TRADE_ID});
        event["canonical_identity_status"] = serde_json::json!("complete");
        let compact = compact_exit_timing_feedback_for_delivery(&event).unwrap();
        let response = learning_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/exit-timing")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&compact).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let response_status = response.status();
        let response_body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            response_status,
            axum::http::StatusCode::OK,
            "Learning exit-timing response: {}",
            String::from_utf8_lossy(&response_body)
        );
        let ack: serde_json::Value = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(ack["accepted"], true);

        let snapshot = learning_app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/decision-snapshot")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(snapshot.status(), axum::http::StatusCode::OK);
        let snapshot: serde_json::Value =
            serde_json::from_slice(&snapshot.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let assessment = snapshot["exit_policy_assessments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|assessment| {
                assessment["profile_id"] == PROFILE_ID && assessment["profile_version"] == 7
            })
            .expect("exact Learning profile assessment");
        assert_eq!(assessment["sample_count"], 0, "assessment={assessment}");
        assert_eq!(assessment["status"], "insufficient_evidence");
        assert!(
            assessment["metrics"]["promotion_blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker == "insufficient_complete_candle_observations")
        );

        server.abort();
        let _ = std::fs::remove_file(&learning_path);
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-shm"));
    }

    static EXIT_PATH_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
}

#[cfg(test)]
#[path = "auto_trader/dated_carry_tests.rs"]
mod dated_carry_tests;

#[cfg(test)]
#[path = "auto_trader/lifecycle_recovery_tests.rs"]
mod lifecycle_recovery_tests;
