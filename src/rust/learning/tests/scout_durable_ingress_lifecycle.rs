use learning::test_support::start_test_scout_coordinator;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::TcpListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use strategy::{
    recover_learning_candidate_batch_for_test, redeliver_learning_candidate_batch_for_test,
    request_learning_route, request_scout_candidate_batch, request_scout_worker_route,
    serve_scout_service_routes_for_test, serve_strategy_worker_routes_for_test,
    ScoutCoordinatorRequest, ScoutCoordinatorResponse, ScoutCoordinatorRouteCommand,
    ScoutCoordinatorRouteResult, ScoutWorkerConfig, ScoutWorkerHttpMethod, Strategy,
    StrategyInsightUpdate,
};

#[derive(Clone)]
struct NoOrderAutoTraderReceiptResponder {
    received: Arc<AtomicUsize>,
}

#[rsocket_rust::async_trait]
impl rsocket_rust::prelude::RSocket for NoOrderAutoTraderReceiptResponder {
    async fn metadata_push(&self, _request: rsocket_rust::prelude::Payload) -> anyhow::Result<()> {
        anyhow::bail!("test no-order receipt endpoint requires request-response")
    }

    async fn fire_and_forget(
        &self,
        _request: rsocket_rust::prelude::Payload,
    ) -> anyhow::Result<()> {
        anyhow::bail!("test no-order receipt endpoint requires request-response")
    }

    async fn request_response(
        &self,
        request: rsocket_rust::prelude::Payload,
    ) -> anyhow::Result<Option<rsocket_rust::prelude::Payload>> {
        let request: ScoutCoordinatorRequest = serde_json::from_slice(
            request
                .data()
                .ok_or_else(|| anyhow::anyhow!("AutoTrader request payload is empty"))?,
        )?;
        let ScoutCoordinatorRequest::WorkerRoute(command) = request else {
            anyhow::bail!("test AutoTrader accepts only worker route commands")
        };
        anyhow::ensure!(
            command.path == "/internal/scout-execution-assignment",
            "unexpected AutoTrader test route: {}",
            command.path
        );
        anyhow::ensure!(
            command.payload["requestId"].is_string()
                && command.payload["sourceInsightEventId"].is_string()
                && command.payload["opportunityClusterId"].is_string(),
            "no-order receipt must be correlated to the exact structural assignment"
        );
        self.received.fetch_add(1, Ordering::Relaxed);
        let response = ScoutCoordinatorResponse::WorkerRoute(ScoutCoordinatorRouteResult {
            request_id: command.request_id,
            status: 200,
            body: json!({
                "test_only_synthetic": true,
                "accepted": true,
                "execution_disposition": "no_order",
                "request_id": command.payload["requestId"],
                "source_insight_event_id": command.payload["sourceInsightEventId"],
                "opportunity_cluster_id": command.payload["opportunityClusterId"],
                "arm_id": command.payload["armId"],
                "arm_role": command.payload["armRole"],
            }),
        });
        Ok(Some(
            rsocket_rust::prelude::Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        _request: rsocket_rust::prelude::Payload,
    ) -> std::pin::Pin<
        Box<
            dyn futures_util::Stream<Item = anyhow::Result<rsocket_rust::prelude::Payload>>
                + Send
                + 'static,
        >,
    > {
        Box::pin(futures_util::stream::once(async {
            Err(anyhow::anyhow!("no-order receipt endpoint does not stream"))
        }))
    }

    fn request_channel(
        &self,
        _requests: rsocket_rust::prelude::Flux<anyhow::Result<rsocket_rust::prelude::Payload>>,
    ) -> rsocket_rust::prelude::Flux<anyhow::Result<rsocket_rust::prelude::Payload>> {
        Box::pin(futures_util::stream::once(async {
            Err(anyhow::anyhow!(
                "no-order receipt endpoint does not accept channels"
            ))
        }))
    }
}

struct AutoTraderEndpointOverride(Option<std::ffi::OsString>);

impl AutoTraderEndpointOverride {
    fn set(endpoint: &str) -> Self {
        let previous = std::env::var_os("AUTO_TRADER_RSOCKET_URL");
        unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", endpoint) };
        Self(previous)
    }
}

impl Drop for AutoTraderEndpointOverride {
    fn drop(&mut self) {
        match self.0.take() {
            Some(previous) => unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", previous) },
            None => unsafe { std::env::remove_var("AUTO_TRADER_RSOCKET_URL") },
        }
    }
}

fn test_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "learning-scout-{label}-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ))
}

fn unused_local_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    address
}

fn rev_sfp_test_only_update() -> StrategyInsightUpdate {
    // Explicitly synthetic test fixture; it cannot support empirical or
    // operational qualification. The typed event traverses production Scout
    // source-to-batch transformation and durable outbox code.
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let parameters = BTreeMap::from([
        ("minimum_penetration_atr".to_owned(), 0.10),
        ("maximum_penetration_atr".to_owned(), 0.50),
        ("reclaim_bars".to_owned(), 3.0),
        ("post_confirmation_bars".to_owned(), 10.0),
        ("pivot_left".to_owned(), 2.0),
        ("pivot_right".to_owned(), 2.0),
    ]);
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
        .strip_prefix("sha256:")
        .unwrap()
        .to_owned();
    let signal = serde_json::from_value(json!({
        "symbol":"BTC-USDT",
        "direction":"bearish",
        "strength":0.8,
        "timestamp":timestamp,
        "stale":false,
        "score":0.8,
        "strategy_candidate":false,
        "strategy":"live-momentum",
        "market_regime":"trend",
        "components":{},
        "candle_reversals":[{
            "detector_id":"REV-SFP:v1",
            "result":"match",
            "direction":"bearish",
            "timeframe_ms":60_000,
            "availability":"available",
            "market_stream_status":"continuous",
            "volume_status":"complete",
            "observed_at_ms":timestamp,
            "level":100.0,
            "sweep_extreme":101.0,
            "target_level":98.0,
            "atr_at_sweep":2.0,
            "penetration_atr":0.2,
            "occurred_at_ms":timestamp-10_000,
            "detected_at_ms":timestamp-9_000,
            "confirmed_at_ms":timestamp-8_000,
            "expiry_at_ms":timestamp+600_000,
            "confirmation_bars":1,
            "opportunity_cluster_id":"op1-00000000000000000000000000000002",
            "catalogue_id":"REV-SFP",
            "opportunity_identity_version":1,
            "detector_version":"REV-SFP:v1",
            "variant_id":"default",
            "parameters_sha256":parameters_sha256,
            "parameters":parameters
        }]
    }))
    .unwrap();
    StrategyInsightUpdate {
        contract_version: strategy::STRATEGY_INSIGHT_UPDATE_VERSION,
        event_id: "test-only-synthetic:insights-event:rev-sfp-1".into(),
        event_time_ms: timestamp,
        signal: Some(signal),
        market: Some(json!({
            "bids":[{"price":99.0}],
            "asks":[{"price":101.0}],
            "updated_at_ms":timestamp
        })),
        taker_fee_rate: Some(0.001),
        daily_snapshot: None,
        dated_carry_scan: None,
        dated_carry_candidate: None,
        dated_carry_settlement: None,
    }
}

fn worker_config(path: PathBuf) -> ScoutWorkerConfig {
    ScoutWorkerConfig {
        strategy: Strategy::LiveMomentum,
        listen_addr: "127.0.0.1:0".into(),
        state_path: path,
        max_in_flight: 1,
        max_payload_bytes: 1_048_576,
        max_persisted_results: 100,
        metrics_listen_addr: "127.0.0.1:0".into(),
        insights_stream_url: "ws://127.0.0.1:1".into(),
        learning_stream_url: "ws://127.0.0.1:1".into(),
    }
}

async fn launch_learning(
    address: &str,
    state_path: &std::path::Path,
    worker_endpoints: &str,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    let task = start_test_scout_coordinator(
        state_path.to_path_buf(),
        address.to_owned(),
        worker_endpoints,
    )
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    task
}

#[tokio::test]
async fn production_rev_sfp_ingress_outbox_and_learning_receipt_survive_restart() {
    let _offline_auto_trader_endpoint_override =
        AutoTraderEndpointOverride::set("ws://127.0.0.1:1");
    let strategy_path = test_path("strategy-outbox");
    let learning_path = test_path("learning-receipt");
    let batch = recover_learning_candidate_batch_for_test(
        worker_config(strategy_path.clone()),
        rev_sfp_test_only_update(),
    )
    .await
    .expect("typed REV-SFP event must traverse production ingress and outbox recovery");

    let source_event_id = "test-only-synthetic:insights-event:rev-sfp-1";
    assert_eq!(batch.mode, strategy::ScoutWorkMode::Evaluate);
    assert_eq!(batch.signals.len(), 1);
    let signal = &batch.signals[0];
    assert_eq!(signal["source_insight_event_id"], source_event_id);
    assert_eq!(signal["structure_attribution"]["catalogue_id"], "REV-SFP");
    assert_eq!(signal["structure_attribution"]["detector_id"], "REV-SFP:v1");
    assert_eq!(
        signal["structure_attribution"]["detector_version"],
        "REV-SFP:v1"
    );
    assert_eq!(signal["structure_attribution"]["variant_id"], "default");
    assert_eq!(
        signal["structure_attribution"]["opportunity_cluster_id"],
        "op1-00000000000000000000000000000002"
    );
    assert_eq!(
        signal["structure_attribution"]["parameters"]["pivot_left"],
        2.0
    );

    let address = unused_local_address();
    let learning_url = format!("ws://{address}");
    let initial_worker_address = unused_local_address();
    let initial_worker_url = format!("ws://{initial_worker_address}");
    let mut initial_worker_config = worker_config(test_path("strategy-learning-receipts"));
    initial_worker_config.listen_addr = initial_worker_address;
    let initial_worker = tokio::spawn(serve_strategy_worker_routes_for_test(initial_worker_config));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let worker_endpoints = format!("live-momentum={initial_worker_url}");
    let service = launch_learning(&address, &learning_path, &worker_endpoints).await;
    let first = request_scout_candidate_batch(&learning_url, &batch)
        .await
        .expect("real Learning RSocket coordinator should accept durable batch");
    assert_eq!(first.result.request_id, batch.request_id);
    assert_eq!(first.payload_hash.len(), 64);
    let duplicate = request_scout_candidate_batch(&learning_url, &batch)
        .await
        .expect("exact retry should use the durable Learning receipt");
    assert_eq!(duplicate, first);
    redeliver_learning_candidate_batch_for_test(
        worker_config(strategy_path.clone()),
        &learning_url,
    )
    .await
    .expect("reopened Strategy outbox must replay receipt and durably ACK the exact payload");
    service.abort();
    let _ = service.await;

    let restarted_service = launch_learning(&address, &learning_path, &worker_endpoints).await;
    let after_restart = request_scout_candidate_batch(&learning_url, &batch)
        .await
        .expect("Learning receipt should survive coordinator restart");
    assert_eq!(after_restart, first);
    let mut changed = batch.clone();
    changed.signals[0]["direction"] = Value::String("bullish".into());
    assert!(
        request_scout_candidate_batch(&learning_url, &changed)
            .await
            .is_err(),
        "same request identity with changed payload must be rejected"
    );
    restarted_service.abort();
    let _ = restarted_service.await;
    initial_worker.abort();
    let _ = initial_worker.await;

    // Exercise actual Strategy RSocket route handling and Learning's composed
    // replay request. These controlled outcomes are synthetic mechanism
    // fixtures only and never qualify performance or certification.
    let receipt_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let receipt_address = receipt_listener.local_addr().unwrap().to_string();
    drop(receipt_listener);
    let no_order_receipts = Arc::new(AtomicUsize::new(0));
    let receipt_responder = NoOrderAutoTraderReceiptResponder {
        received: Arc::clone(&no_order_receipts),
    };
    let receipt_server = rsocket_rust::prelude::RSocketFactory::receive()
        .transport(
            rsocket_rust_transport_websocket::WebsocketServerTransport::from(
                receipt_address.clone(),
            ),
        )
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(receipt_responder.clone()))
        }))
        .serve();
    let receipt_task = tokio::spawn(async move { receipt_server.await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _auto_trader_endpoint_override =
        AutoTraderEndpointOverride::set(&format!("ws://{receipt_address}"));

    let strategy_route_address = unused_local_address();
    let strategy_route_url = format!("ws://{strategy_route_address}");
    let mut strategy_route_config = worker_config(test_path("strategy-replay-routes"));
    strategy_route_config.listen_addr = strategy_route_address;
    let strategy_routes = tokio::spawn(serve_scout_service_routes_for_test(strategy_route_config));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let learning_address = unused_local_address();
    let learning_url = format!("ws://{learning_address}");
    let route_learning_path = test_path("learning-replay-receipts");
    let route_learning = launch_learning(
        &learning_address,
        &route_learning_path,
        &format!("live-momentum={strategy_route_url}"),
    )
    .await;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let comparison_id = format!("test-only-synthetic:paired:{source_event_id}");
    let specs = strategy::scout_parameter_specs(Strategy::LiveMomentum);
    let spec = specs
        .first()
        .expect("LiveMomentum must expose scout parameters");
    let tested_parameters = BTreeMap::from([(spec.key.clone(), spec.default)]);
    let specs_json = serde_json::to_value(&specs).unwrap();
    let context = "scout:live:live-momentum:BTC-USDT:trend:profile:profile-test-rev-sfp:trade";
    let baseline_decision_id = "test-only-planned-baseline";
    let candidate_decision_id = "test-only-planned-candidate";
    let mut baseline_audit = (*signal).clone();
    baseline_audit["decision_id"] = json!(baseline_decision_id);
    baseline_audit["scout_exit_scenario"] = json!("strategy");
    baseline_audit["scout_entry_price"] = json!(99.0);
    baseline_audit["scout_entry_bid"] = json!(99.0);
    baseline_audit["scout_notional_usd"] = json!(500.0);
    baseline_audit["stop_loss_percent"] = json!(2.0);
    baseline_audit["take_profit_percent"] = json!(1.0);
    baseline_audit["source_insight_event_id"] = json!(source_event_id);
    baseline_audit["source_learning_profile_id"] = json!("profile-test-rev-sfp");
    baseline_audit["source_learning_profile_version"] = json!(1);
    baseline_audit["strategy_decision"] = json!({
        "source_insight_event_id":source_event_id,
        "structure_attribution":signal["structure_attribution"],
        "learning_profile_id":"profile-test-rev-sfp",
        "learning_profile_version":1,
    });
    baseline_audit["strategy_parameters"] = serde_json::to_value(&tested_parameters).unwrap();
    baseline_audit["scout_parameter_probe"] = json!(false);
    baseline_audit["scout_comparison_role"] = json!("baseline");
    let mut candidate_audit = baseline_audit.clone();
    candidate_audit["decision_id"] = json!(candidate_decision_id);
    candidate_audit["scout_comparison_role"] = json!("variant");
    candidate_audit["scout_comparison_id"] = json!(comparison_id);
    candidate_audit["scout_parameter_key"] = json!(spec.key);
    candidate_audit["scout_parameter_value"] = json!(spec.default);
    let plan = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-rev-sfp-production-plan".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/scout-plan".into(),
            payload: json!({
                "request_id":"test-only-rev-sfp-production-plan",
                "now_ms":now_ms,
                "max_active_batches":1,
                "max_active_variants_per_profile":2,
                "legacy_cooldowns":{},
                "legacy_comparisons":[],
                "candidates":[{
                    "generate_group_id":false,
                    "sample_group_id":signal["structure_attribution"]["opportunity_cluster_id"],
                    "cooldown_key":format!(
                        "daily|{}",
                        signal["structure_attribution"]["opportunity_cluster_id"]
                            .as_str()
                            .unwrap()
                    ),
                    "profile_key":"profile-test-rev-sfp|BTC-USDT|live-momentum",
                    "eligible":true,
                    "parameter_variant":false,
                    "cooldown_ms":1,
                    "audit_plans":[baseline_audit,candidate_audit],
                    "audit_templates":[],
                    "sample_payload":null,
                    "daily_policy":null,
                    "live_policy":null
                }]
            }),
        },
    )
    .await
    .expect("Learning must route Scout planning through the actual Strategy service handler");
    assert_eq!(
        plan.status, 200,
        "production Scout plan handler: {}",
        plan.body
    );
    assert_eq!(
        plan.body["selected_groups"][0],
        signal["structure_attribution"]["opportunity_cluster_id"]
    );
    assert!(plan.body["audits"].as_array().is_some_and(|audits| {
        [baseline_decision_id, candidate_decision_id]
            .iter()
            .all(|decision_id| {
                audits
                    .iter()
                    .any(|audit| audit["decision_id"] == *decision_id)
            })
    }));
    assert!(
        no_order_receipts.load(Ordering::Relaxed) > 0,
        "REV-SFP planning should deliver structural assignments to the explicit no-order receipt endpoint"
    );
    // The durable source-history boundary is initialized lazily by the
    // production Learning worker. Timestamp outcomes after the actual plan
    // has crossed that boundary so causal replay does not discard this pair.
    let outcome_time_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
        + 2_000;
    let make_outcome = |decision_id: &str, role: &str, pnl: f64| {
        let mut outcome = json!({
            "decision_id":decision_id,
            "source_insight_event_id":source_event_id,
            "learning_context":context,
            "simulated_net_pnl_usd":pnl,
            "net_return_percent":pnl / 100.0,
            "signal_timestamp_ms":outcome_time_ms,
            "evaluated_timestamp_ms":outcome_time_ms + 1_000,
            "market_regime":"trend",
            "taker_fee_rate":0.001,
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "source_profile_id":"profile-test-rev-sfp",
            "source_profile_version":1,
            "structure_attribution":signal["structure_attribution"].clone(),
            "strategy_parameters":tested_parameters,
            "exit_scenario":"strategy",
            // Keep the shared cluster as the durable replay sample-group
            // identity so Learning's paired rows can be checked against the
            // exact source opportunity even though the replay DTO is compact.
            "sample_group_id":signal["structure_attribution"]["opportunity_cluster_id"],
            "scout_comparison_role":role,
            "strategy_parameter_specs":specs_json,
        });
        if role == "baseline" {
            outcome["scout_comparison_ids"] = json!([comparison_id]);
        } else {
            outcome["scout_comparison_id"] = json!(comparison_id);
            outcome["scout_parameter_key"] = json!(spec.key);
            outcome["scout_parameter_value"] = json!(spec.default);
        }
        outcome
    };
    for (id, role, pnl) in [
        (baseline_decision_id, "baseline", 1.0),
        (candidate_decision_id, "variant", 2.0),
    ] {
        let result = request_scout_worker_route(
            &learning_url,
            &ScoutCoordinatorRouteCommand {
                request_id: format!("test-only-submit-{id}"),
                strategy: Some(Strategy::LiveMomentum),
                method: ScoutWorkerHttpMethod::Post,
                path: "/scout-outcome".into(),
                payload: make_outcome(id, role, pnl),
            },
        )
        .await
        .expect("Learning must route outcomes to the actual Strategy RSocket handler");
        assert_eq!(
            result.status, 204,
            "production outcome handler: {}",
            result.body
        );
    }
    let outcome_census = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-outcome-census".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/outcomes?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("Learning must route the outcome census to the actual Scout service handler");
    assert_eq!(outcome_census.status, 200);
    assert_eq!(outcome_census.body["coverage"]["complete"], true);
    assert!(outcome_census.body["outcomes"]
        .as_array()
        .is_some_and(|outcomes| {
            [baseline_decision_id, candidate_decision_id]
                .iter()
                .all(|decision_id| {
                    outcomes
                        .iter()
                        .any(|outcome| outcome["decision_id"] == *decision_id)
                })
        }));
    let instance_census = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-instance-census".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/instances?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("Learning must route instance census to the actual Scout service handler");
    assert_eq!(instance_census.status, 200);
    assert_eq!(instance_census.body["coverage"]["complete"], true);
    assert!(instance_census.body["instances"]
        .as_array()
        .is_some_and(|instances| {
            [baseline_decision_id, candidate_decision_id]
                .iter()
                .all(|decision_id| {
                    instances
                        .iter()
                        .any(|instance| instance["decision_id"] == *decision_id)
                })
        }));
    let replay = request_learning_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-exact-paired-replay".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/scout-replay/paired-returns".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("Learning must execute its production paired replay route");
    assert_eq!(
        replay.status, 200,
        "Learning paired replay: {}",
        replay.body
    );
    assert_eq!(
        replay.body["scoutPortfolioSourceInstances"]["coverage"]["complete"], true,
        "paired replay must consume the complete production Strategy source-instance census"
    );
    let pairs = replay.body["pairedObservations"]
        .as_array()
        .expect("paired replay should return the production paired observation array");
    let pair = pairs
        .iter()
        .find(|pair| pair["comparison_id"] == comparison_id)
        .unwrap_or_else(|| {
            panic!(
                "exact baseline/variant comparison should be paired; replay={}, outcomes={}, instances={}",
                replay.body,
                outcome_census.body["outcomes"],
                instance_census.body["instances"]
            )
        });
    assert_eq!(pair["baseline"]["decision_id"], baseline_decision_id);
    assert_eq!(pair["candidate"]["decision_id"], candidate_decision_id);
    assert_eq!(
        pair["evidence_group_id"], signal["structure_attribution"]["opportunity_cluster_id"],
        "the paired replay must retain the exact structural opportunity grouping"
    );
    for leg in [&pair["baseline"], &pair["candidate"]] {
        assert_eq!(leg["source_insight_event_id"], source_event_id);
    }
    assert_eq!(
        pair["baseline"]["profile_id"],
        pair["candidate"]["profile_id"]
    );
    // Learning persists the stable structure replay identity when this
    // combined replay also contains structure-policy output.
    let persisted_run_id = replay.body["structureReplayId"]
        .as_str()
        .or_else(|| replay.body["runId"].as_str())
        .unwrap()
        .to_owned();
    route_learning.abort();
    let _ = route_learning.await;
    let restarted_replay_service = launch_learning(
        &learning_address,
        &route_learning_path,
        &format!("live-momentum={strategy_route_url}"),
    )
    .await;
    let runs = request_learning_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-replay-run-restart".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/scout-replay/runs".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("restarted Learning coordinator should expose its durable replay run");
    assert_eq!(runs.status, 200);
    let persisted_run = runs.body["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|run| run["runId"] == persisted_run_id))
        .unwrap_or_else(|| panic!("paired replay run {persisted_run_id} must survive Learning coordinator restart: {}", runs.body));
    assert_eq!(persisted_run["coverage"]["matchedPairs"], 1);
    assert_eq!(
        persisted_run["exactProfileSourceCoverage"],
        replay.body["exactProfileSourceCoverage"]
    );
    assert_eq!(persisted_run["datasetHash"], replay.body["datasetHash"]);
    restarted_replay_service.abort();
    let _ = restarted_replay_service.await;
    strategy_routes.abort();
    let _ = strategy_routes.await;
    receipt_task.abort();
    let _ = receipt_task.await;

    let stale_path = test_path("stale");
    let mut stale = rev_sfp_test_only_update();
    stale.signal.as_mut().unwrap().stale = true;
    assert!(
        recover_learning_candidate_batch_for_test(worker_config(stale_path.clone()), stale)
            .await
            .is_err(),
        "stale source event must not enter the durable queue"
    );
    let malformed_path = test_path("malformed");
    let mut malformed = rev_sfp_test_only_update();
    malformed.market = None;
    assert!(
        recover_learning_candidate_batch_for_test(worker_config(malformed_path.clone()), malformed)
            .await
            .is_err(),
        "source event without market evidence must not enter the durable queue"
    );
    let missing_event_path = test_path("missing-event");
    let mut missing_event = rev_sfp_test_only_update();
    missing_event.event_id.clear();
    assert!(
        recover_learning_candidate_batch_for_test(
            worker_config(missing_event_path.clone()),
            missing_event
        )
        .await
        .is_err(),
        "a source signal without an event identity must not enter the durable queue"
    );
    let expired_path = test_path("expired");
    let mut expired = rev_sfp_test_only_update();
    expired.signal.as_mut().unwrap().candle_reversals[0].expiry_at_ms =
        Some(expired.event_time_ms.saturating_sub(9_000));
    let expired_batch =
        recover_learning_candidate_batch_for_test(worker_config(expired_path.clone()), expired)
            .await
            .expect(
                "a non-structural live signal may remain eligible for ordinary Scout evaluation",
            );
    assert!(
        expired_batch.signals.iter().all(|signal| {
            signal["structure_attribution"].is_null()
                && signal["candle_reversals"][0]["availability"] == "available"
        }),
        "an expired source occurrence must be excluded from durable structural attribution"
    );

    for path in [
        strategy_path,
        learning_path,
        stale_path,
        malformed_path,
        missing_event_path,
        expired_path,
        route_learning_path,
    ] {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
