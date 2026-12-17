#![recursion_limit = "256"]

use learning::test_support::start_test_scout_coordinator;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use strategy::{
    ScoutCoordinatorRequest, ScoutCoordinatorResponse, ScoutCoordinatorRouteCommand,
    ScoutCoordinatorRouteResult, ScoutWorkerConfig, ScoutWorkerHttpMethod, Strategy,
    StrategyInsightUpdate, recover_learning_candidate_batch_for_test,
    redeliver_learning_candidate_batch_for_test, request_learning_route,
    request_scout_candidate_batch, request_scout_worker_route, serve_scout_service_routes_for_test,
    serve_strategy_worker_routes_for_test,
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
    let incomplete_parameters_sha256 =
        strategy::StructureAttribution::parameters_sha256_for(&BTreeMap::new())
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
    let pattern_parameters = BTreeMap::from([
        ("pivot_left".to_owned(), 2.0),
        ("pivot_right".to_owned(), 2.0),
    ]);
    let pattern_parameters_sha256 =
        strategy::StructureAttribution::parameters_sha256_for(&pattern_parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
    let rectangle_parameters = BTreeMap::from([
        ("shared_confirmed_channel_lines".to_owned(), 1.0),
        (
            "confirmed_alternating_boundary_interactions".to_owned(),
            4.0,
        ),
        ("minimum_formation_bars".to_owned(), 10.0),
        ("maximum_formation_bars".to_owned(), 100.0),
        ("maximum_boundary_drift_atr".to_owned(), 0.25),
        ("minimum_width_atr".to_owned(), 0.5),
        ("maximum_width_atr".to_owned(), 8.0),
        ("strict_closed_bar_breakout".to_owned(), 1.0),
        ("invalidation_close_reclaims_rectangle".to_owned(), 1.0),
        ("expiry_bars_after_line_confirmation".to_owned(), 20.0),
    ]);
    let rectangle_parameters_sha256 =
        strategy::StructureAttribution::parameters_sha256_for(&rectangle_parameters)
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
        },{
            "detector_id":"CLASS-DOUBLE:v1",
            "result":"match",
            "direction":"bearish",
            "timeframe_ms":60_000,
            "availability":"available",
            "market_stream_status":"continuous",
            "volume_status":"complete",
            "observed_at_ms":timestamp,
            "occurred_at_ms":timestamp-60_000,
            "detected_at_ms":timestamp-20_000,
            "confirmed_at_ms":timestamp-10_000,
            "expiry_at_ms":timestamp+1_200_000,
            "opportunity_cluster_id":"op1-00000000000000000000000000000003",
            "catalogue_id":"CLASS-DOUBLE",
            "opportunity_identity_version":1,
            "detector_version":"CLASS-DOUBLE:v1",
            "variant_id":"default",
            "parameters_sha256":pattern_parameters_sha256,
            "parameters":pattern_parameters,
            "pattern_geometry":{
                "detector_id":"CLASS-DOUBLE:v1",
                "observed_at_ms":timestamp,
                "pivots":[
                    [timestamp-240_000,85.0],
                    [timestamp-180_000,100.0],
                    [timestamp-120_000,94.0],
                    [timestamp-60_000,100.1]
                ],
                "pivot_detection_at_ms":[
                    timestamp-180_000,timestamp-120_000,timestamp-60_000,timestamp-20_000
                ],
                "pivot_confirmation_at_ms":[
                    timestamp-180_000,timestamp-120_000,timestamp-60_000,timestamp-20_000
                ],
                "invalidation_anchor_index":3,
                "invalidation_level":100.1,
                "target_level":87.95,
                "occurred_at_ms":timestamp-60_000,
                "detected_at_ms":timestamp-20_000,
                "confirmed_at_ms":timestamp-10_000,
                "expiry_at_ms":timestamp+1_200_000
            }
        },{
            "detector_id":"CLASS-HS:v1",
            "result":"match",
            "direction":"bearish",
            "timeframe_ms":60_000,
            "availability":"available",
            "market_stream_status":"continuous",
            "volume_status":"complete",
            "observed_at_ms":timestamp,
            "occurred_at_ms":timestamp-60_000,
            "detected_at_ms":timestamp-20_000,
            "confirmed_at_ms":timestamp-10_000,
            "expiry_at_ms":timestamp+1_200_000,
            "opportunity_cluster_id":"op1-00000000000000000000000000000004",
            "catalogue_id":"CLASS-HS",
            "opportunity_identity_version":1,
            "detector_version":"CLASS-HS:v1",
            "variant_id":"default",
            "parameters_sha256":pattern_parameters_sha256,
            "parameters":pattern_parameters,
            "pattern_geometry":{
                "detector_id":"CLASS-HS:v1",
                "observed_at_ms":timestamp,
                "pivots":[
                    [timestamp-300_000,95.0],
                    [timestamp-240_000,97.5],
                    [timestamp-180_000,105.0],
                    [timestamp-120_000,97.0],
                    [timestamp-60_000,96.0]
                ],
                "pivot_detection_at_ms":[
                    timestamp-240_000,timestamp-180_000,timestamp-120_000,
                    timestamp-60_000,timestamp-20_000
                ],
                "pivot_confirmation_at_ms":[
                    timestamp-240_000,timestamp-180_000,timestamp-120_000,
                    timestamp-60_000,timestamp-20_000
                ],
                "invalidation_anchor_index":2,
                "invalidation_level":105.0,
                "target_level":88.0,
                "occurred_at_ms":timestamp-60_000,
                "detected_at_ms":timestamp-20_000,
                "confirmed_at_ms":timestamp-10_000,
                "expiry_at_ms":timestamp+1_200_000
            }
        },{
            "detector_id":"CLASS-RECTANGLE:v1",
            "result":"match",
            "direction":"bearish",
            "timeframe_ms":60_000,
            "availability":"available",
            "market_stream_status":"continuous",
            "volume_status":"complete",
            "observed_at_ms":timestamp,
            "occurred_at_ms":timestamp-240_000,
            "detected_at_ms":timestamp-50_000,
            "confirmed_at_ms":timestamp-10_000,
            "expiry_at_ms":timestamp+1_200_000,
            "opportunity_cluster_id":"op1-00000000000000000000000000000005",
            "catalogue_id":"CLASS-RECTANGLE",
            "opportunity_identity_version":1,
            "detector_version":"CLASS-RECTANGLE:v1",
            "variant_id":"default",
            "parameters_sha256":rectangle_parameters_sha256,
            "parameters":rectangle_parameters,
            "pattern_geometry":{
                "detector_id":"CLASS-RECTANGLE:v1",
                "observed_at_ms":timestamp,
                "pivots":[
                    [timestamp-240_000,110.0],
                    [timestamp-180_000,100.0],
                    [timestamp-120_000,111.0],
                    [timestamp-60_000,99.0]
                ],
                "pivot_detection_at_ms":[
                    timestamp-230_000,timestamp-170_000,timestamp-110_000,timestamp-50_000
                ],
                "pivot_confirmation_at_ms":[
                    timestamp-220_000,timestamp-160_000,timestamp-100_000,timestamp-40_000
                ],
                "invalidation_anchor_index":2,
                "invalidation_level":111.0,
                "target_level":85.25,
                "occurred_at_ms":timestamp-240_000,
                "detected_at_ms":timestamp-50_000,
                "confirmed_at_ms":timestamp-10_000,
                "expiry_at_ms":timestamp+1_200_000
            }
        },{
            "detector_id":"REV-2BAR:v1",
            "result":"match",
            "direction":"bearish",
            "timeframe_ms":60_000,
            "availability":"available",
            "market_stream_status":"continuous",
            "volume_status":"complete",
            "observed_at_ms":timestamp,
            "level":99.0,
            "occurred_at_ms":timestamp-7_000,
            "detected_at_ms":timestamp-6_000,
            "confirmed_at_ms":timestamp-5_000,
            "expiry_at_ms":timestamp+600_000,
            "opportunity_identity_version":0,
            "catalogue_id":"REV-2BAR",
            "detector_version":"REV-2BAR:v1",
            "variant_id":"default",
            "parameters_sha256":incomplete_parameters_sha256,
            "parameters":{}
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
        insights_rpc_url: "ws://127.0.0.1:2".into(),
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
async fn scout_ingress_uses_configured_learning_snapshot_endpoint() {
    let _offline_auto_trader_endpoint_override =
        AutoTraderEndpointOverride::set("ws://127.0.0.1:1");
    let address = unused_local_address();
    let learning_url = format!("ws://{address}");
    let service = launch_learning(&address, &test_path("learning-snapshot-config"), "").await;

    let mut config = worker_config(test_path("strategy-snapshot-config"));
    config.learning_stream_url = learning_url;
    let batch = recover_learning_candidate_batch_for_test(config, rev_sfp_test_only_update())
        .await
        .expect("Strategy live ingress must use its configured local Learning endpoint");
    assert_eq!(batch.mode, strategy::ScoutWorkMode::Evaluate);
    assert_eq!(batch.signals.len(), 5);
    assert!(batch.signals.iter().all(|signal| {
        signal["source_insight_event_id"] == "test-only-synthetic:insights-event:rev-sfp-1"
    }));

    service.abort();
    let _ = service.await;
}

#[tokio::test]
async fn production_rev_sfp_ingress_outbox_and_learning_receipt_survive_restart() {
    let _offline_auto_trader_endpoint_override =
        AutoTraderEndpointOverride::set("ws://127.0.0.1:1");
    let strategy_path = test_path("strategy-outbox");
    let learning_path = test_path("learning-receipt");
    let address = unused_local_address();
    let learning_url = format!("ws://{address}");
    let initial_worker_address = unused_local_address();
    let initial_worker_url = format!("ws://{initial_worker_address}");
    let mut initial_worker_config = worker_config(test_path("strategy-learning-receipts"));
    initial_worker_config.listen_addr = initial_worker_address;
    let initial_worker = tokio::spawn(serve_strategy_worker_routes_for_test(initial_worker_config));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let worker_endpoints = format!("live-momentum={initial_worker_url}");
    // Production ingress fetches a Learning snapshot before it can persist its
    // durable candidate outbox. Start the local coordinator first so this test
    // exercises the production route without depending on the deliberately
    // unreachable default endpoint from worker_config().
    let service = launch_learning(&address, &learning_path, &worker_endpoints).await;
    let profile_snapshot = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        strategy::request_scout_profile_snapshot_for(
            &learning_url,
            vec!["BTC-USDT".into()],
            vec!["live-momentum".into()],
        ),
    )
    .await
    .expect("local Learning profile snapshot route must respond promptly")
    .expect("local Learning profile snapshot route must be reachable");
    assert!(
        profile_snapshot
            .get("profiles")
            .and_then(Value::as_array)
            .is_some()
    );
    let mut config = worker_config(strategy_path.clone());
    config.learning_stream_url = learning_url.clone();
    let insight_route_address = unused_local_address();
    config.insights_stream_url = format!("ws://{insight_route_address}");
    config.listen_addr = insight_route_address;
    let insight_routes = tokio::spawn(serve_scout_service_routes_for_test(config.clone()));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let batch =
        recover_learning_candidate_batch_for_test(config.clone(), rev_sfp_test_only_update())
            .await
            .expect("typed REV-SFP event must traverse production ingress and outbox recovery");

    let source_event_id = "test-only-synthetic:insights-event:rev-sfp-1";
    assert_eq!(batch.mode, strategy::ScoutWorkMode::Evaluate);
    assert_eq!(batch.signals.len(), 5);
    let signal = batch
        .signals
        .iter()
        .find(|signal| signal["structure_attribution"]["catalogue_id"] == "REV-SFP")
        .expect("supported REV-SFP attribution should remain its own candidate");
    let observation_signal = batch
        .signals
        .iter()
        .find(|signal| signal["structure_observation"]["catalogue_id"] == "REV-2BAR")
        .expect("incomplete REV-2BAR source observation should remain acquisition evidence");
    let source_observation = observation_signal["structure_observation"].clone();
    assert_eq!(
        observation_signal["structure_evidence_disposition"],
        "incomplete"
    );
    assert_eq!(
        source_observation["schema_version"],
        "structure_observation:v1"
    );
    assert_eq!(
        source_observation["source_projection"]["detector_id"],
        "REV-2BAR:v1"
    );
    assert!(observation_signal["structure_attribution"].is_null());
    assert!(observation_signal["structure_policy_reference"].is_null());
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
    let class_double_signal = batch
        .signals
        .iter()
        .find(|signal| signal["structure_attribution"]["catalogue_id"] == "CLASS-DOUBLE")
        .expect("complete CLASS-DOUBLE source geometry should become an attributed candidate");
    let class_hs_signal = batch
        .signals
        .iter()
        .find(|signal| signal["structure_attribution"]["catalogue_id"] == "CLASS-HS")
        .expect("complete CLASS-HS source geometry should become an attributed candidate");
    let class_rectangle_signal = batch
        .signals
        .iter()
        .find(|signal| signal["structure_attribution"]["catalogue_id"] == "CLASS-RECTANGLE")
        .expect("complete CLASS-RECTANGLE source geometry should become an attributed candidate");
    let rectangle_parameters_sha256 =
        class_rectangle_signal["structure_attribution"]["parameters_sha256"]
            .as_str()
            .and_then(|hash| hash.strip_prefix("sha256:"))
            .expect("rectangle parameters must carry the verified canonical hash")
            .to_owned();
    for (candidate, catalogue, detector, cluster) in [
        (
            class_double_signal,
            "CLASS-DOUBLE",
            "CLASS-DOUBLE:v1",
            "op1-00000000000000000000000000000003",
        ),
        (
            class_hs_signal,
            "CLASS-HS",
            "CLASS-HS:v1",
            "op1-00000000000000000000000000000004",
        ),
        (
            class_rectangle_signal,
            "CLASS-RECTANGLE",
            "CLASS-RECTANGLE:v1",
            "op1-00000000000000000000000000000005",
        ),
    ] {
        assert_eq!(candidate["source_insight_event_id"], source_event_id);
        assert_eq!(
            candidate["structure_attribution"]["catalogue_id"],
            catalogue
        );
        assert_eq!(candidate["structure_attribution"]["detector_id"], detector);
        assert_eq!(
            candidate["structure_attribution"]["opportunity_cluster_id"],
            cluster
        );
        assert_eq!(
            candidate["structure_attribution"]["context"]["structure_pattern_geometry"]["detector_id"],
            detector
        );
    }
    assert_eq!(
        class_rectangle_signal["structure_attribution"]["parameters"]
            .as_object()
            .unwrap()
            .len(),
        10,
        "rectangle attribution must retain the exact verified canonical parameter set"
    );
    assert_eq!(
        class_rectangle_signal["structure_attribution"]["parameters_sha256"],
        format!("sha256:{rectangle_parameters_sha256}")
    );

    let first = request_scout_candidate_batch(&learning_url, &batch)
        .await
        .expect("real Learning RSocket coordinator should accept durable batch");
    assert_eq!(first.result.request_id, batch.request_id);
    assert_eq!(first.payload_hash.len(), 64);
    let duplicate = request_scout_candidate_batch(&learning_url, &batch)
        .await
        .expect("exact retry should use the durable Learning receipt");
    assert_eq!(duplicate, first);
    redeliver_learning_candidate_batch_for_test(config.clone(), &learning_url)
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
    insight_routes.abort();
    let _ = insight_routes.await;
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
    let strategy_routes = tokio::spawn(serve_scout_service_routes_for_test(
        strategy_route_config.clone(),
    ));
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
    // Seed the real Strategy snapshot-cache route with an explicitly
    // synthetic profile. Source occurrences enter through /live-inputs;
    // production generation, pairing, plan persistence and the REV-SFP
    // AutoTrader assignment route remain unchanged. No outcomes are
    // fabricated for these unfilled assignments.
    let automatic_parameters = strategy::scout_parameter_specs(Strategy::LiveMomentum)
        .into_iter()
        .map(|spec| (spec.key, spec.default))
        .collect::<BTreeMap<_, _>>();
    let learning_snapshot = json!({
        "profiles":[{
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "profile_id":"test-only-automatic-scout-profile",
            "version":1,
            "parameters":automatic_parameters.clone()
        }],
        "scout_parameter_variants":[],
        "walk_forward_evidence":{},
        "structure_policies":[],
        "structure_policy_assessments":[]
    });
    let snapshot_result = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-live-snapshot-cache".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/internal/learning-snapshot".into(),
            payload: learning_snapshot,
        },
    )
    .await
    .expect("test-only profile fixture must traverse the real Strategy snapshot-cache route");
    assert_eq!(snapshot_result.status, 204);

    let prepare_live_structure_source = |source: &Value| {
        let mut source = source.clone();
        let momentum_window = automatic_parameters
            .get("momentum_lookback_seconds")
            .copied()
            .unwrap_or(10.0) as u64;
        let trend_window = automatic_parameters
            .get("trend_lookback_seconds")
            .copied()
            .unwrap_or(300.0) as u64;
        source["timestamp"] = json!(now_ms);
        source["book_updated_at_ms"] = json!(now_ms);
        source["price"] = json!(100.0);
        source["best_bid"] = json!(99.99);
        source["best_ask"] = json!(100.01);
        // LiveMomentum's production evaluator also enforces the profile's
        // minimum signal-strength gate. The source batch fixture may omit or
        // carry a sub-threshold strength, so provide a deterministic
        // evaluator-valid bearish input without changing policy thresholds.
        source["direction"] = json!("bearish");
        source["strength"] = json!(0.8);
        source["score"] = json!(0.8);
        source["strategy_candidate"] = json!(false);
        source["components"]["momentum_by_window"] =
            json!([{"window_seconds":momentum_window,"value":-0.1}]);
        source["components"]["trend_volatility_units_by_window"] =
            json!([{"window_seconds":trend_window,"value":-0.1}]);
        source
    };
    let automatic_class_sources = vec![
        prepare_live_structure_source(class_double_signal),
        prepare_live_structure_source(class_hs_signal),
        prepare_live_structure_source(class_rectangle_signal),
    ];
    let automatic_rectangle_source = automatic_class_sources[2].clone();
    let generated_candidates = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-direct-live-candidate-boundary".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/live-candidates".into(),
            payload: json!({
                "signals":automatic_class_sources,
                "profiles":[{
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "parameters":automatic_parameters,
                    "profile_id":"test-only-automatic-scout-profile",
                    "profile_version":1,
                    "market_regime":null
                }],
                "structure_policies":[]
            }),
        },
    )
    .await
    .expect("production live-candidate boundary must accept the exact scheduler inputs");
    assert_eq!(generated_candidates.status, 200);
    let generated_candidates = generated_candidates
        .body
        .as_array()
        .expect("production live-candidate boundary must return candidate rows");
    assert_eq!(
        generated_candidates.len(),
        3,
        "real production evaluator must generate all exact structural source candidates: {:?}",
        generated_candidates
            .iter()
            .map(|candidate| json!({
                "source_insight_event_id":candidate["source_insight_event_id"],
                "catalogue_id":candidate["structure_attribution"]["catalogue_id"],
                "opportunity_cluster_id":candidate["structure_attribution"]["opportunity_cluster_id"],
                "direction":candidate["direction"],
                "strength":candidate["strength"],
                "strategy_decision":candidate["strategy_decision"]
            }))
            .collect::<Vec<_>>()
    );
    for source in [
        &class_double_signal,
        &class_hs_signal,
        &class_rectangle_signal,
    ] {
        let source_event = source["source_insight_event_id"].as_str().unwrap();
        let attribution = &source["structure_attribution"];
        assert!(
            generated_candidates.iter().any(|candidate| {
                candidate["source_insight_event_id"] == source_event
                    && candidate["structure_attribution"] == *attribution
                    && candidate["direction"] == "bearish"
            }),
            "production candidate generation must preserve exact source lineage for {source_event}"
        );
    }
    // The production scheduler has a global durable active-sample cap. Keep
    // the lifecycle's bounded assignment population focused on the rectangle
    // source so this acceptance does not depend on which other structures
    // consume capacity first; all three still traverse `/live-candidates`
    // above.
    let automatic_plan = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-automatic-class-rectangle-plan".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/live-inputs".into(),
            payload: json!({"signals":[automatic_rectangle_source]}),
        },
    )
    .await
    .expect("production live-input scheduler must accept typed structural candidates");
    assert_eq!(
        automatic_plan.status, 202,
        "production automatic structure assignment route: {}",
        automatic_plan.body
    );
    let automatic_instances = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-automatic-structure-instance-census".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/instances?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("production automatic plans must be durable Scout source instances");
    assert_eq!(automatic_instances.status, 200);
    assert_eq!(automatic_instances.body["coverage"]["complete"], true);
    let automatic_instances = automatic_instances.body["instances"]
        .as_array()
        .expect("automatic instance census must include source rows");
    let automatic_census_summary = automatic_instances
        .iter()
        .take(20)
        .map(|instance| {
            json!({
                "source_insight_event_id":instance["source_insight_event_id"],
                "catalogue_id":instance["structure_attribution"]["catalogue_id"],
                "opportunity_cluster_id":instance["structure_attribution"]["opportunity_cluster_id"],
                "role":instance["scout_comparison_role"],
                "sample_group_id":instance["scout_sample_group_id"],
                "comparison_id":instance["scout_comparison_id"],
                "comparison_ids":instance["scout_comparison_ids"]
            })
        })
        .collect::<Vec<_>>();
    let mut automatic_opportunity_groups = BTreeSet::new();
    for (source, catalogue) in [(class_rectangle_signal, "CLASS-RECTANGLE")] {
        let attribution = &source["structure_attribution"];
        let source_event = source["source_insight_event_id"].as_str().unwrap();
        let cluster = attribution["opportunity_cluster_id"].as_str().unwrap();
        let baseline = automatic_instances
            .iter()
            .find(|instance| {
                instance["structure_attribution"]["catalogue_id"] == catalogue
                    && instance["structure_attribution"]["opportunity_cluster_id"] == cluster
                    && instance["source_insight_event_id"] == source_event
                    && instance["scout_comparison_role"] == "baseline"
            })
            .unwrap_or_else(|| {
                panic!(
                    "automatic production scheduler omitted {catalogue} baseline; instance_count={}, first_instances={:?}",
                    automatic_instances.len(),
                    automatic_census_summary
                )
            });
        assert_eq!(baseline["structure_attribution"], *attribution);
        let comparison_ids = baseline["scout_comparison_ids"]
            .as_array()
            .expect("automatic baseline must declare its paired variant IDs");
        assert!(!comparison_ids.is_empty());
        let variants = automatic_instances
            .iter()
            .filter(|instance| {
                instance["structure_attribution"] == baseline["structure_attribution"]
                    && instance["scout_sample_group_id"] == baseline["scout_sample_group_id"]
                    && instance["source_insight_event_id"] == source_event
                    && instance["scout_comparison_role"] == "variant"
            })
            .collect::<Vec<_>>();
        assert_eq!(
            variants.len(),
            comparison_ids.len(),
            "rectangle scheduler must persist every declared candidate arm"
        );
        assert!(comparison_ids.iter().all(|comparison_id| {
            variants
                .iter()
                .any(|instance| &instance["scout_comparison_id"] == comparison_id)
        }));
        let candidate = automatic_instances
            .iter()
            .find(|instance| {
                instance["structure_attribution"] == baseline["structure_attribution"]
                    && instance["scout_sample_group_id"] == baseline["scout_sample_group_id"]
                    && instance["source_insight_event_id"] == source_event
                    && instance["scout_comparison_role"] == "variant"
                    && comparison_ids
                        .iter()
                        .any(|comparison| comparison == &instance["scout_comparison_id"])
            })
            .unwrap_or_else(|| {
                panic!("automatic production scheduler omitted {catalogue} variant")
            });
        assert_eq!(candidate["source_insight_event_id"], source_event);
        assert_eq!(
            candidate["structure_attribution"]["opportunity_cluster_id"],
            cluster
        );
        assert!(candidate["scout_parameter_key"].is_string());
        assert!(candidate["scout_parameter_value"].is_number());
        let sample_group_id = baseline["scout_sample_group_id"]
            .as_str()
            .filter(|group| !group.is_empty())
            .expect("automatic baseline must persist a non-empty Scout sample group");
        automatic_opportunity_groups.insert(sample_group_id.to_owned());
    }
    assert_eq!(
        automatic_opportunity_groups.len(),
        1,
        "the isolated rectangle opportunity must retain its own bounded pair group"
    );

    // Exercise production automatic REV-SFP assignment delivery using the
    // explicitly no-order endpoint. It can create a receipt, never a fill or
    // an eligible market outcome.
    let mut automatic_sfp_parameters = automatic_parameters.clone();
    let sfp_stop = automatic_sfp_parameters
        .get_mut("stop_loss_percent")
        .expect("LiveMomentum profile must expose its stop-loss parameter");
    *sfp_stop += 0.01;
    let sfp_snapshot_result = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-rev-sfp-live-snapshot-cache".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/internal/learning-snapshot".into(),
            payload: json!({
                "profiles":[{
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "profile_id":"test-only-automatic-rev-sfp-profile",
                    "version":1,
                    "parameters":automatic_sfp_parameters
                }],
                "scout_parameter_variants":[],
                "walk_forward_evidence":{},
                "structure_policies":[],
                "structure_policy_assessments":[]
            }),
        },
    )
    .await
    .expect("second test-only profile must traverse the real Strategy cache route");
    assert_eq!(sfp_snapshot_result.status, 204);
    let automatic_sfp_assignment = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-automatic-rev-sfp-assignment".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/live-inputs".into(),
            payload: json!({
                "signals":[prepare_live_structure_source(signal)]
            }),
        },
    )
    .await
    .expect("production automatic REV-SFP scheduling must route to AutoTrader");
    assert_eq!(automatic_sfp_assignment.status, 202);
    assert!(
        no_order_receipts.load(Ordering::Relaxed) > 0,
        "automatic REV-SFP assignment must receive the explicit no-order receipt"
    );
    let automatic_sfp_instances = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-automatic-rev-sfp-receipt-census".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/instances?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("automatic REV-SFP assignment receipt must persist in the real Scout instance ledger");
    assert_eq!(automatic_sfp_instances.status, 200);
    let sfp_attribution = &signal["structure_attribution"];
    let sfp_receipted_instance = automatic_sfp_instances.body["instances"]
        .as_array()
        .and_then(|instances| {
            instances.iter().find(|instance| {
                instance["structure_attribution"] == *sfp_attribution
                    && instance["source_insight_event_id"] == source_event_id
                    && instance["scout_execution_assignment_receipts"]
                        .as_array()
                        .is_some_and(|receipts| !receipts.is_empty())
            })
        })
        .unwrap_or_else(|| {
            panic!(
                "automatic REV-SFP no-order receipt was not durable: {}",
                automatic_sfp_instances.body
            )
        });
    let assignment_receipts = sfp_receipted_instance["scout_execution_assignment_receipts"]
        .as_array()
        .unwrap();
    assert!(assignment_receipts.iter().all(|entry| {
        entry["assignment"]["sourceInsightEventId"] == source_event_id
            && entry["assignment"]["opportunityClusterId"]
                == sfp_attribution["opportunity_cluster_id"]
            && entry["receipt"]["test_only_synthetic"] == true
            && entry["receipt"]["execution_disposition"] == "no_order"
    }));
    let unfilled_outcomes = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-unfilled-outcome-census".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/outcomes?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("unfilled automatic Scout assignments must have a durable production census");
    assert_eq!(unfilled_outcomes.status, 200);
    assert_eq!(unfilled_outcomes.body["coverage"]["complete"], true);
    assert_eq!(
        unfilled_outcomes.body["outcomes"],
        json!([]),
        "no-order automatic assignments must not be counted as eligible outcomes"
    );

    let comparison_id = format!("test-only-synthetic:paired:{source_event_id}");
    // The durable paired-replay half below uses CLASS-DOUBLE, while the
    // source-to-outbox receipt above also carries REV-SFP and CLASS-HS.
    let paired_signal = class_double_signal;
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
    baseline_audit["structure_observation"] = source_observation.clone();
    baseline_audit["structure_evidence_disposition"] = json!("incomplete");
    baseline_audit["strategy_decision"] = json!({
        "source_insight_event_id":source_event_id,
        "structure_attribution":paired_signal["structure_attribution"],
        "learning_profile_id":"profile-test-rev-sfp",
        "learning_profile_version":1,
    });
    baseline_audit["strategy_parameters"] = serde_json::to_value(&tested_parameters).unwrap();
    baseline_audit["scout_parameter_probe"] = json!(false);
    baseline_audit["scout_comparison_role"] = json!("baseline");
    let mut candidate_audit = baseline_audit.clone();
    candidate_audit["structure_observation"] = Value::Null;
    candidate_audit["structure_evidence_disposition"] = Value::Null;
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
                "max_active_batches":8,
                "max_active_variants_per_profile":2,
                "legacy_cooldowns":{},
                "legacy_comparisons":[],
                "candidates":[{
                    "generate_group_id":false,
                    "sample_group_id":paired_signal["structure_attribution"]["opportunity_cluster_id"],
                    "cooldown_key":format!(
                        "daily|{}",
                        paired_signal["structure_attribution"]["opportunity_cluster_id"]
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
        paired_signal["structure_attribution"]["opportunity_cluster_id"]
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
            "profile_id":"profile-test-rev-sfp",
            "profile_version":1,
            "source_profile_id":"profile-test-rev-sfp",
            "source_profile_version":1,
            "structure_attribution":paired_signal["structure_attribution"].clone(),
            "strategy_parameters":tested_parameters,
            "exit_scenario":"strategy",
            // Keep the shared cluster as the durable replay sample-group
            // identity so Learning's paired rows can be checked against the
            // exact source opportunity even though the replay DTO is compact.
            "sample_group_id":paired_signal["structure_attribution"]["opportunity_cluster_id"],
            "scout_comparison_role":role,
            "strategy_parameter_specs":specs_json,
        });
        if role == "baseline" {
            outcome["structure_observation"] = source_observation.clone();
            outcome["structure_evidence_disposition"] = json!("incomplete");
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

    // Repeat the exact production plan → outcome → replay path for a second
    // independently identified catalogue opportunity from the same typed
    // source event. The fixture is synthetic mechanism evidence only; it
    // proves paired acquisition/replay lineage, not an empirical edge.
    let hs_comparison_id = format!("test-only-synthetic:paired:class-hs:{source_event_id}");
    let hs_baseline_decision_id = "test-only-planned-class-hs-baseline";
    let hs_candidate_decision_id = "test-only-planned-class-hs-candidate";
    let mut hs_baseline_audit = baseline_audit.clone();
    hs_baseline_audit["decision_id"] = json!(hs_baseline_decision_id);
    hs_baseline_audit["source_learning_profile_id"] = json!("profile-test-class-hs");
    hs_baseline_audit["strategy_decision"]["structure_attribution"] =
        class_hs_signal["structure_attribution"].clone();
    let mut hs_candidate_audit = hs_baseline_audit.clone();
    hs_candidate_audit["structure_observation"] = Value::Null;
    hs_candidate_audit["structure_evidence_disposition"] = Value::Null;
    hs_candidate_audit["decision_id"] = json!(hs_candidate_decision_id);
    hs_candidate_audit["scout_comparison_role"] = json!("variant");
    hs_candidate_audit["scout_comparison_id"] = json!(hs_comparison_id);
    hs_candidate_audit["scout_parameter_key"] = json!(spec.key);
    hs_candidate_audit["scout_parameter_value"] = json!(spec.default);
    let hs_plan = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-class-hs-production-plan".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/scout-plan".into(),
            payload: json!({
                "request_id":"test-only-class-hs-production-plan",
                "now_ms":now_ms,
                "max_active_batches":8,
                "max_active_variants_per_profile":2,
                "legacy_cooldowns":{},
                "legacy_comparisons":[],
                "candidates":[{
                    "generate_group_id":false,
                    "sample_group_id":class_hs_signal["structure_attribution"]["opportunity_cluster_id"],
                    "cooldown_key":format!(
                        "daily|{}",
                        class_hs_signal["structure_attribution"]["opportunity_cluster_id"]
                            .as_str()
                            .unwrap()
                    ),
                    "profile_key":"profile-test-class-hs|BTC-USDT|live-momentum",
                    "eligible":true,
                    "parameter_variant":false,
                    "cooldown_ms":1,
                    "audit_plans":[hs_baseline_audit,hs_candidate_audit],
                    "audit_templates":[],
                    "sample_payload":null,
                    "daily_policy":null,
                    "live_policy":null
                }]
            }),
        },
    )
    .await
    .expect("Learning must route the second catalogue plan through the actual Strategy handler");
    assert_eq!(
        hs_plan.status, 200,
        "CLASS-HS production plan: {}",
        hs_plan.body
    );
    assert_eq!(
        hs_plan.body["selected_groups"][0],
        class_hs_signal["structure_attribution"]["opportunity_cluster_id"]
    );
    assert!(hs_plan.body["audits"].as_array().is_some_and(|audits| {
        [hs_baseline_decision_id, hs_candidate_decision_id]
            .iter()
            .all(|decision_id| {
                audits
                    .iter()
                    .any(|audit| audit["decision_id"] == *decision_id)
            })
    }));
    for (id, role, pnl) in [
        (hs_baseline_decision_id, "baseline", 0.5),
        (hs_candidate_decision_id, "variant", 0.25),
    ] {
        let mut outcome = make_outcome(id, role, pnl);
        outcome["structure_attribution"] = class_hs_signal["structure_attribution"].clone();
        outcome["sample_group_id"] =
            class_hs_signal["structure_attribution"]["opportunity_cluster_id"].clone();
        if role == "baseline" {
            outcome["scout_comparison_ids"] = json!([hs_comparison_id]);
        } else {
            outcome["scout_comparison_id"] = json!(hs_comparison_id);
        }
        let result = request_scout_worker_route(
            &learning_url,
            &ScoutCoordinatorRouteCommand {
                request_id: format!("test-only-submit-{id}"),
                strategy: Some(Strategy::LiveMomentum),
                method: ScoutWorkerHttpMethod::Post,
                path: "/scout-outcome".into(),
                payload: outcome,
            },
        )
        .await
        .expect("Learning must route CLASS-HS outcomes through the actual Strategy handler");
        assert_eq!(
            result.status, 204,
            "CLASS-HS production outcome: {}",
            result.body
        );
    }
    let rectangle_comparison_id =
        format!("test-only-synthetic:paired:class-rectangle:{source_event_id}");
    let rectangle_baseline_decision_id = "test-only-planned-class-rectangle-baseline";
    let rectangle_candidate_decision_id = "test-only-planned-class-rectangle-candidate";
    let mut rectangle_baseline_audit = baseline_audit.clone();
    rectangle_baseline_audit["decision_id"] = json!(rectangle_baseline_decision_id);
    rectangle_baseline_audit["source_learning_profile_id"] = json!("profile-test-class-rectangle");
    rectangle_baseline_audit["sample_group_id"] =
        class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"].clone();
    rectangle_baseline_audit["strategy_decision"]["structure_attribution"] =
        class_rectangle_signal["structure_attribution"].clone();
    let mut rectangle_candidate_audit = rectangle_baseline_audit.clone();
    rectangle_candidate_audit["structure_observation"] = Value::Null;
    rectangle_candidate_audit["structure_evidence_disposition"] = Value::Null;
    rectangle_candidate_audit["decision_id"] = json!(rectangle_candidate_decision_id);
    rectangle_candidate_audit["scout_comparison_role"] = json!("variant");
    rectangle_candidate_audit["scout_comparison_id"] = json!(rectangle_comparison_id);
    rectangle_candidate_audit["scout_parameter_key"] = json!(spec.key);
    rectangle_candidate_audit["scout_parameter_value"] = json!(spec.default);
    let rectangle_plan = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-class-rectangle-production-plan".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Post,
            path: "/scout-plan".into(),
            payload: json!({
                "request_id":"test-only-class-rectangle-production-plan",
                "now_ms":now_ms,
                "max_active_batches":8,
                "max_active_variants_per_profile":2,
                "legacy_cooldowns":{},
                "legacy_comparisons":[],
                "candidates":[{
                    "generate_group_id":false,
                    "sample_group_id":class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"],
                    "cooldown_key":format!(
                        "daily|{}",
                        class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"]
                            .as_str()
                            .unwrap()
                    ),
                    "profile_key":"profile-test-class-rectangle|BTC-USDT|live-momentum",
                    "eligible":true,
                    "parameter_variant":false,
                    "cooldown_ms":1,
                    "audit_plans":[rectangle_baseline_audit,rectangle_candidate_audit],
                    "audit_templates":[],
                    "sample_payload":null,
                    "daily_policy":null,
                    "live_policy":null
                }]
            }),
        },
    )
    .await
    .expect("Learning must route CLASS-RECTANGLE planning through the production Strategy handler");
    assert_eq!(
        rectangle_plan.status, 200,
        "CLASS-RECTANGLE production plan: {}",
        rectangle_plan.body
    );
    assert_eq!(
        rectangle_plan.body["selected_groups"][0],
        class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"]
    );
    assert!(
        rectangle_plan.body["audits"]
            .as_array()
            .is_some_and(|audits| {
                [
                    rectangle_baseline_decision_id,
                    rectangle_candidate_decision_id,
                ]
                .iter()
                .all(|decision_id| {
                    audits
                        .iter()
                        .any(|audit| audit["decision_id"] == *decision_id)
                })
            })
    );
    for (id, role, pnl) in [
        (rectangle_baseline_decision_id, "baseline", 0.1),
        (rectangle_candidate_decision_id, "variant", -0.1),
    ] {
        let mut outcome = make_outcome(id, role, pnl);
        outcome["structure_attribution"] = class_rectangle_signal["structure_attribution"].clone();
        outcome["sample_group_id"] =
            class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"].clone();
        if role == "baseline" {
            outcome["scout_comparison_ids"] = json!([rectangle_comparison_id]);
        } else {
            outcome["scout_comparison_id"] = json!(rectangle_comparison_id);
        }
        let result = request_scout_worker_route(
            &learning_url,
            &ScoutCoordinatorRouteCommand {
                request_id: format!("test-only-submit-{id}"),
                strategy: Some(Strategy::LiveMomentum),
                method: ScoutWorkerHttpMethod::Post,
                path: "/scout-outcome".into(),
                payload: outcome,
            },
        )
        .await
        .expect(
            "Learning must route CLASS-RECTANGLE outcomes through the production Strategy handler",
        );
        assert_eq!(
            result.status, 204,
            "CLASS-RECTANGLE production outcome: {}",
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
    assert!(
        outcome_census.body["outcomes"]
            .as_array()
            .is_some_and(|outcomes| {
                [baseline_decision_id, candidate_decision_id]
                    .iter()
                    .all(|decision_id| {
                        outcomes
                            .iter()
                            .any(|outcome| outcome["decision_id"] == *decision_id)
                    })
                    && [hs_baseline_decision_id, hs_candidate_decision_id]
                        .iter()
                        .all(|decision_id| {
                            outcomes
                                .iter()
                                .any(|outcome| outcome["decision_id"] == *decision_id)
                        })
                    && [
                        rectangle_baseline_decision_id,
                        rectangle_candidate_decision_id,
                    ]
                    .iter()
                    .all(|decision_id| {
                        outcomes
                            .iter()
                            .any(|outcome| outcome["decision_id"] == *decision_id)
                    })
            })
    );
    let durable_baseline = outcome_census.body["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|outcome| outcome["decision_id"] == baseline_decision_id)
        .unwrap();
    assert_eq!(
        durable_baseline["structure_observation"], observation_signal["structure_observation"],
        "durable Strategy outcome should retain the exact source-issued observation"
    );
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
    assert!(
        instance_census.body["instances"]
            .as_array()
            .is_some_and(|instances| {
                [
                    baseline_decision_id,
                    candidate_decision_id,
                    hs_baseline_decision_id,
                    hs_candidate_decision_id,
                    rectangle_baseline_decision_id,
                    rectangle_candidate_decision_id,
                ]
                .iter()
                .all(|decision_id| {
                    instances
                        .iter()
                        .any(|instance| instance["decision_id"] == *decision_id)
                })
            })
    );

    // Restart the actual Strategy Scout service against the same SQLite file
    // before Learning consumes its source evidence. This proves that both
    // durable outcomes and acquisition-created portfolio instances survive a
    // service restart; the responder is still the production router/handlers.
    strategy_routes.abort();
    let _ = strategy_routes.await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let strategy_routes = tokio::spawn(serve_scout_service_routes_for_test(
        strategy_route_config.clone(),
    ));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let restarted_outcome_census = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-outcome-census-after-strategy-restart".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/outcomes?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("restarted Strategy must serve its durable production outcome census");
    assert_eq!(restarted_outcome_census.status, 200);
    assert_eq!(restarted_outcome_census.body["coverage"]["complete"], true);
    assert_eq!(
        restarted_outcome_census.body["outcomes"], outcome_census.body["outcomes"],
        "Strategy SQLite outcome history must be unchanged after server restart"
    );
    let restarted_instance_census = request_scout_worker_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-instance-census-after-strategy-restart".into(),
            strategy: Some(Strategy::LiveMomentum),
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/instances?page=0&page_size=100".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("restarted Strategy must serve its durable production instance census");
    assert_eq!(restarted_instance_census.status, 200);
    assert_eq!(restarted_instance_census.body["coverage"]["complete"], true);
    assert_eq!(
        restarted_instance_census.body["instances"], instance_census.body["instances"],
        "Strategy SQLite acquisition instances must be unchanged after server restart"
    );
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
    assert_eq!(
        pairs.len(),
        3,
        "the source event should yield the exact CLASS-DOUBLE, CLASS-HS, and CLASS-RECTANGLE pairs"
    );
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
        pair["candidate"]["structure_attribution"]["catalogue_id"],
        "CLASS-DOUBLE"
    );
    assert_eq!(
        pair["structure_observation"],
        observation_signal["structure_observation"]
    );
    assert!(pair["baseline"]["structure_observation"].is_object());
    assert!(pair["candidate"]["structure_observation"].is_null());
    assert_eq!(pair["structure_observation_disposition"], "incomplete");
    assert_eq!(
        pair["evidence_group_id"], paired_signal["structure_attribution"]["opportunity_cluster_id"],
        "the paired replay must retain the exact structural opportunity grouping"
    );
    let hs_pair = pairs
        .iter()
        .find(|pair| pair["comparison_id"] == hs_comparison_id)
        .expect("CLASS-HS baseline and variant must also reach durable paired replay");
    assert_eq!(hs_pair["baseline"]["decision_id"], hs_baseline_decision_id);
    assert_eq!(
        hs_pair["candidate"]["decision_id"],
        hs_candidate_decision_id
    );
    assert_eq!(
        hs_pair["candidate"]["structure_attribution"]["catalogue_id"],
        "CLASS-HS"
    );
    assert_eq!(
        hs_pair["evidence_group_id"],
        class_hs_signal["structure_attribution"]["opportunity_cluster_id"],
        "CLASS-HS paired replay must retain its exact source opportunity group"
    );
    assert_ne!(
        pair["evidence_group_id"], hs_pair["evidence_group_id"],
        "the two catalogue pairs must retain distinct source opportunity groups"
    );
    let rectangle_pair = pairs
        .iter()
        .find(|pair| pair["comparison_id"] == rectangle_comparison_id)
        .expect("CLASS-RECTANGLE baseline and variant must reach durable paired replay");
    assert_eq!(
        rectangle_pair["baseline"]["decision_id"],
        rectangle_baseline_decision_id
    );
    assert_eq!(
        rectangle_pair["candidate"]["decision_id"],
        rectangle_candidate_decision_id
    );
    assert_eq!(
        rectangle_pair["candidate"]["structure_attribution"],
        class_rectangle_signal["structure_attribution"],
        "paired Learning replay must preserve the exact verified rectangle identity"
    );
    assert_eq!(
        rectangle_pair["evidence_group_id"],
        class_rectangle_signal["structure_attribution"]["opportunity_cluster_id"],
        "rectangle replay grouping must remain the source-issued opportunity cluster"
    );
    assert_eq!(
        rectangle_pair["baseline"]["source_insight_event_id"],
        source_event_id
    );
    assert_eq!(
        rectangle_pair["candidate"]["source_insight_event_id"],
        source_event_id
    );
    assert_eq!(
        rectangle_pair["candidate"]["structure_attribution"]["detector_id"],
        "CLASS-RECTANGLE:v1"
    );
    assert_eq!(
        rectangle_pair["candidate"]["structure_attribution"]["detector_version"],
        "CLASS-RECTANGLE:v1"
    );
    assert_eq!(
        rectangle_pair["candidate"]["structure_attribution"]["variant_id"],
        "default"
    );
    assert_eq!(
        rectangle_pair["candidate"]["structure_attribution"]["parameters_sha256"],
        format!("sha256:{rectangle_parameters_sha256}")
    );
    assert_eq!(
        rectangle_pair["baseline"]["structure_attribution"],
        class_rectangle_signal["structure_attribution"],
        "baseline arm must retain the same exact source identity as its candidate"
    );
    assert_ne!(
        rectangle_pair["evidence_group_id"],
        pair["evidence_group_id"]
    );
    assert_ne!(
        rectangle_pair["evidence_group_id"],
        hs_pair["evidence_group_id"]
    );
    let mut paired_decision_ids = vec![
        baseline_decision_id,
        candidate_decision_id,
        hs_baseline_decision_id,
        hs_candidate_decision_id,
        rectangle_baseline_decision_id,
        rectangle_candidate_decision_id,
    ];
    paired_decision_ids.sort_unstable();
    paired_decision_ids.dedup();
    assert_eq!(
        paired_decision_ids.len(),
        6,
        "each paired observation must retain its own baseline and candidate decision IDs"
    );
    for leg in [&hs_pair["baseline"], &hs_pair["candidate"]] {
        assert_eq!(leg["source_insight_event_id"], source_event_id);
    }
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
    assert_eq!(persisted_run["coverage"]["matchedPairs"], 3);
    let replay_catalogue = persisted_run["structureCatalogueCoverage"]["catalogue"]
        .as_array()
        .unwrap();
    let registry = strategy::structure_catalogue::STRUCTURE_CATALOGUE;
    assert_eq!(
        persisted_run["structureCatalogueCoverage"]["registry_count"],
        registry.len(),
        "the durable replay gap census must reflect the authoritative current Strategy registry"
    );
    assert_eq!(replay_catalogue.len(), registry.len());
    let replay_catalogue_ids = replay_catalogue
        .iter()
        .map(|entry| entry["catalogue_id"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        replay_catalogue_ids.len(),
        registry.len(),
        "the durable catalogue census must contain each registry ID exactly once"
    );
    for registered in registry {
        let coverage = replay_catalogue
            .iter()
            .find(|entry| entry["catalogue_id"] == registered.id)
            .unwrap_or_else(|| panic!("durable catalogue census omitted {}", registered.id));
        let pair_count = coverage["pair_count"].as_u64().unwrap();
        let source_observation_count = coverage["source_observation_count"].as_u64().unwrap();
        match strategy::structure_catalogue::structure_catalogue_capability(registered.id) {
            Some(strategy::structure_catalogue::StructureCatalogueCapability::Unsupported) => {
                assert_eq!(coverage["disposition"], "unsupported");
                assert_eq!(
                    coverage["acquisition_gap_reason"], "detector_not_implemented",
                    "unimplemented {} needs an explicit durable rejection reason",
                    registered.id
                );
            }
            Some(strategy::structure_catalogue::StructureCatalogueCapability::Supported)
                if pair_count == 0 =>
            {
                assert_eq!(coverage["disposition"], "untested");
                let gap_reason = coverage["acquisition_gap_reason"]
                    .as_str()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or_else(|| panic!("{} has no explicit acquisition gap", registered.id));
                assert_eq!(
                    gap_reason,
                    if source_observation_count == 0 {
                        "no_attributed_structure_pair_observed"
                    } else {
                        "source_observations_not_pairable"
                    },
                    "{} must distinguish no source opportunity from an unpairable source observation",
                    registered.id
                );
            }
            Some(strategy::structure_catalogue::StructureCatalogueCapability::Supported) => {
                let dispositions = coverage["disposition_counts"].as_object().unwrap();
                assert!(
                    dispositions
                        .values()
                        .any(|count| count.as_u64().unwrap_or_default() > 0),
                    "{} has paired evidence without a durable disposition",
                    registered.id
                );
            }
            None => panic!(
                "registered catalogue ID {} has no declared capability",
                registered.id
            ),
        }
    }
    let rectangle_catalogue_coverage = replay_catalogue
        .iter()
        .find(|entry| entry["catalogue_id"] == "CLASS-RECTANGLE")
        .expect("durable catalogue census must include CLASS-RECTANGLE");
    assert_eq!(rectangle_catalogue_coverage["pair_count"], 1);
    assert_eq!(rectangle_catalogue_coverage["disposition"], "untested");
    assert_eq!(
        rectangle_catalogue_coverage["disposition_counts"]["untested"], 1,
        "synthetic mechanism replay must remain explicitly untested"
    );
    let rev2bar = replay_catalogue
        .iter()
        .find(|entry| entry["catalogue_id"] == "REV-2BAR")
        .unwrap();
    assert_eq!(
        rev2bar["source_observation_count"], 3,
        "the same incomplete REV-2BAR source observation is carried once by each paired opportunity"
    );
    assert_eq!(
        rev2bar["source_observation_disposition_counts"]["incomplete"],
        3
    );
    assert_eq!(
        persisted_run["structureCatalogueCoverage"],
        replay.body["structureCatalogueCoverage"]
    );
    assert!(
        replay.body["structurePolicyAssessments"]
            .as_array()
            .is_some_and(|assessments| {
                assessments
                    .iter()
                    .any(|assessment| assessment["identity"]["catalogue_id"] == "CLASS-DOUBLE")
                    && assessments
                        .iter()
                        .all(|assessment| assessment["identity"]["catalogue_id"] != "REV-2BAR")
            }),
        "paired replay must retain the exact CLASS-DOUBLE policy assessment: assessments={}, candidate_attribution={}, candidate_profile={} candidate_profile_version={} source_profile={} source_profile_version={}",
        replay.body["structurePolicyAssessments"],
        pair["candidate"]["structure_attribution"],
        pair["candidate"]["profile_id"],
        pair["candidate"]["profile_version"],
        pair["candidate"]["source_profile_id"],
        pair["candidate"]["source_profile_version"]
    );
    assert_eq!(
        persisted_run["exactProfileSourceCoverage"],
        replay.body["exactProfileSourceCoverage"]
    );
    assert_eq!(persisted_run["datasetHash"], replay.body["datasetHash"]);
    let replay_after_restart = request_learning_route(
        &learning_url,
        &ScoutCoordinatorRouteCommand {
            request_id: "test-only-paired-replay-after-restart".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/scout-replay/paired-returns".into(),
            payload: Value::Null,
        },
    )
    .await
    .expect("restarted Learning coordinator should rebuild paired replay from durable outcomes");
    assert_eq!(replay_after_restart.status, 200);
    let restarted_pairs = replay_after_restart.body["pairedObservations"]
        .as_array()
        .expect("restarted paired replay should return production observations");
    assert_eq!(restarted_pairs.len(), 3);
    for (comparison_id, catalogue_id, opportunity_id, expected_baseline, expected_candidate) in [
        (
            comparison_id,
            "CLASS-DOUBLE",
            pair["evidence_group_id"].as_str().unwrap(),
            baseline_decision_id,
            candidate_decision_id,
        ),
        (
            hs_comparison_id,
            "CLASS-HS",
            hs_pair["evidence_group_id"].as_str().unwrap(),
            hs_baseline_decision_id,
            hs_candidate_decision_id,
        ),
        (
            rectangle_comparison_id,
            "CLASS-RECTANGLE",
            rectangle_pair["evidence_group_id"].as_str().unwrap(),
            rectangle_baseline_decision_id,
            rectangle_candidate_decision_id,
        ),
    ] {
        let restarted_pair = restarted_pairs
            .iter()
            .find(|item| item["comparison_id"] == comparison_id)
            .unwrap_or_else(|| panic!("restarted replay omitted {catalogue_id} pair"));
        assert_eq!(
            restarted_pair["candidate"]["structure_attribution"]["catalogue_id"],
            catalogue_id
        );
        assert_eq!(restarted_pair["evidence_group_id"], opportunity_id);
        assert_eq!(restarted_pair["baseline"]["decision_id"], expected_baseline);
        assert_eq!(
            restarted_pair["candidate"]["decision_id"],
            expected_candidate
        );
        if catalogue_id == "CLASS-RECTANGLE" {
            assert_eq!(
                restarted_pair["candidate"]["structure_attribution"],
                class_rectangle_signal["structure_attribution"],
                "Learning restart must preserve the exact canonical rectangle identity and hash"
            );
            assert_eq!(
                restarted_pair["baseline"]["structure_attribution"],
                class_rectangle_signal["structure_attribution"]
            );
        }
        for leg in [&restarted_pair["baseline"], &restarted_pair["candidate"]] {
            assert_eq!(leg["source_insight_event_id"], source_event_id);
        }
    }
    assert_eq!(
        replay_after_restart.body["structureCatalogueCoverage"],
        persisted_run["structureCatalogueCoverage"],
        "all per-ID acquisition gaps and dispositions must be unchanged across Learning restart"
    );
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
    for reversal in &mut expired.signal.as_mut().unwrap().candle_reversals {
        reversal.expiry_at_ms = Some(expired.event_time_ms.saturating_sub(9_000));
        if let Some(geometry) = reversal.pattern_geometry.as_mut() {
            geometry.expiry_at_ms = reversal.expiry_at_ms;
        }
    }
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
