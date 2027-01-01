use anyhow::{Context, bail};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Method, Request, StatusCode},
};
use futures_util::{Stream, stream};
use rsocket_rust::prelude::*;
use rsocket_rust_transport_websocket::WebsocketServerTransport;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{pin::Pin, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tower::ServiceExt;

const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RouteRequest {
    Scout(strategy::ScoutCoordinatorRequest),
    Browser(BrowserRouteRequest),
}

#[derive(Debug, Deserialize)]
struct BrowserRouteRequest {
    method: String,
    path: String,
    #[serde(default)]
    body: Option<Value>,
}

#[derive(Debug, Serialize)]
struct BrowserRouteResponse {
    status: u16,
    body: Box<RawValue>,
}

struct AutoTraderResponder(
    Router,
    Option<::auto_trader::auto_trader::AutoTraderSocketApi>,
    SnapshotResponseCache,
    SnapshotResponseCache,
);

const SNAPSHOT_RESPONSE_CACHE_TTL: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
struct SnapshotResponseCache {
    cached: Arc<Mutex<Option<(tokio::time::Instant, Bytes)>>>,
}

impl SnapshotResponseCache {
    async fn get_or_build<F, Fut>(&self, build: F) -> anyhow::Result<Bytes>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<Bytes>>,
    {
        // Hold the cache lock through construction so a burst of snapshot
        // requests from newly connected browser tabs performs one upstream
        // build instead of multiplying the same four internal route reads.
        let mut cached = self.cached.lock().await;
        if let Some((created_at, body)) = cached.as_ref()
            && created_at.elapsed() < SNAPSHOT_RESPONSE_CACHE_TTL
        {
            return Ok(body.clone());
        }

        let body = build().await?;
        *cached = Some((tokio::time::Instant::now(), body.clone()));
        Ok(body)
    }
}

#[rsocket_rust::async_trait]
impl RSocket for AutoTraderResponder {
    async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
        bail!("AutoTrader accepts application calls using request-response only")
    }

    async fn fire_and_forget(&self, request: Payload) -> anyhow::Result<()> {
        let bytes = request.data().context("empty AutoTrader notification")?;
        let notification: strategy::LearningProfileUpdated =
            serde_json::from_slice(bytes).context("invalid Learning profile notification")?;
        anyhow::ensure!(
            notification.is_valid(),
            "invalid Learning profile identities/versions"
        );
        let socket_api = self
            .1
            .clone()
            .context("AutoTrader Learning profile handler is unavailable")?;
        tokio::spawn(async move {
            if let Err(error) = refresh_learning_snapshot(socket_api, Some(notification)).await {
                ::auto_trader::service_log!(
                    "WARN",
                    "Asynchronous Learning profile refresh did not complete: {error:#}"
                );
            }
        });
        Ok(())
    }

    async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
        let bytes = request.data().context("empty AutoTrader route request")?;
        // Live Strategy reports are the highest-volume request-response path.
        // Decode them directly from the input slice so this path avoids first
        // allocating a generic JSON tree and then deep-cloning it for a second
        // typed decode.
        if let Ok(socket_request) =
            serde_json::from_slice::<strategy::LiveStrategySocketRequest>(bytes)
        {
            let response = dispatch_live_strategy_request(&self.1, socket_request).await;
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ));
        }
        let value: Value =
            serde_json::from_slice(bytes).context("invalid AutoTrader RSocket route request")?;
        if value.get("route").and_then(Value::as_str) == Some("autotrader:snapshot") {
            let response = self
                .2
                .get_or_build(|| async {
                    let snapshot = build_snapshot(&self.0).await?;
                    Ok(Bytes::from(serde_json::to_vec(&serde_json::json!({
                        "type": "snapshot",
                        "state": snapshot,
                    }))?))
                })
                .await?;
            return Ok(Some(Payload::builder().set_data(response).build()));
        }
        let request: RouteRequest =
            serde_json::from_value(value).context("invalid AutoTrader RSocket route request")?;
        let response = match request {
            RouteRequest::Browser(request) => {
                if request.method == "GET" && request.path == "/positions/auto-trader" {
                    self.3
                        .get_or_build(|| async {
                            let result = dispatch_route(
                                &self.0,
                                &request.method,
                                &request.path,
                                request.body,
                            )
                            .await?;
                            Ok(Bytes::from(serde_json::to_vec(&result)?))
                        })
                        .await?
                        .to_vec()
                } else {
                    let result =
                        dispatch_route(&self.0, &request.method, &request.path, request.body)
                            .await?;
                    serde_json::to_vec(&result)?
                }
            }
            RouteRequest::Scout(strategy::ScoutCoordinatorRequest::WorkerRoute(command)) => {
                if command.strategy.is_some() {
                    bail!("AutoTrader routes are not strategy-partitioned");
                }
                let method = match command.method {
                    strategy::ScoutWorkerHttpMethod::Get => "GET",
                    strategy::ScoutWorkerHttpMethod::Put => "PUT",
                    strategy::ScoutWorkerHttpMethod::Post => "POST",
                    strategy::ScoutWorkerHttpMethod::Delete => "DELETE",
                };
                let result = dispatch_route(
                    &self.0,
                    method,
                    &command.path,
                    (command.payload != Value::Null).then_some(command.payload),
                )
                .await?;
                serde_json::to_vec(&strategy::ScoutCoordinatorResponse::WorkerRoute(
                    strategy::ScoutCoordinatorRouteResult {
                        request_id: command.request_id,
                        status: result.status,
                        body: serde_json::from_str(result.body.get())?,
                    },
                ))?
            }
            RouteRequest::Scout(_) => bail!("unsupported AutoTrader RSocket operation"),
        };
        Ok(Some(Payload::builder().set_data(response).build()))
    }

    fn request_stream(
        &self,
        request: Payload,
    ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        let route = request
            .data()
            .and_then(|data| serde_json::from_slice::<Value>(data).ok())
            .and_then(|request| {
                request
                    .get("route")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        if route.as_deref() != Some("autotrader:snapshot") {
            return Box::pin(stream::once(async {
                Err(anyhow::anyhow!("unsupported AutoTrader RSocket stream"))
            }));
        }
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!("AutoTrader snapshots use request-response"))
        }))
    }

    fn request_channel(
        &self,
        _requests: Flux<anyhow::Result<Payload>>,
    ) -> Flux<anyhow::Result<Payload>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!(
                "AutoTrader RSocket does not support request-channel"
            ))
        }))
    }
}

/// Cold-path, event-triggered fetch of the latest persisted Learning snapshot.
/// Startup calls this once to recover notifications missed while AutoTrader was
/// offline; profile-update RSocket events call it on demand during operation.
pub(crate) async fn refresh_learning_snapshot(
    socket_api: ::auto_trader::auto_trader::AutoTraderSocketApi,
    notification: Option<strategy::LearningProfileUpdated>,
) -> anyhow::Result<()> {
    let retry_delays = [
        Duration::ZERO,
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(5),
        Duration::from_secs(10),
        Duration::from_secs(20),
    ];
    let mut last_error = None;
    let mut attempt = 0usize;
    loop {
        if notification.is_none() && attempt >= retry_delays.len() {
            break;
        }
        let delay = retry_delays[attempt.min(retry_delays.len() - 1)];
        attempt = attempt.saturating_add(1);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let response = ::auto_trader::service_rpc::learning_request(
            strategy::ScoutWorkerHttpMethod::Get,
            "/decision-snapshot",
            None,
        )
        .await;
        match response {
            Ok(response) if (200..300).contains(&response.status) => {
                match serde_json::from_value::<strategy::LearnedProfileSnapshot>(response.body) {
                    Ok(snapshot) => {
                        if notification.as_ref().is_some_and(|notification| {
                            !snapshot_satisfies_notification(notification, &snapshot)
                        }) {
                            last_error = Some(anyhow::anyhow!(
                                "persisted Learning snapshot is behind its profile notification"
                            ));
                            continue;
                        }
                        socket_api.apply_learning_snapshot(snapshot).await;
                        return Ok(());
                    }
                    Err(error) => last_error = Some(anyhow::Error::from(error)),
                }
            }
            Ok(response) => {
                last_error = Some(anyhow::anyhow!(
                    "Learning decision snapshot returned HTTP {}",
                    response.status
                ));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| anyhow::anyhow!("Learning snapshot refresh was not attempted")))
}

fn snapshot_satisfies_notification(
    notification: &strategy::LearningProfileUpdated,
    snapshot: &strategy::LearnedProfileSnapshot,
) -> bool {
    notification.profiles.iter().all(|expected| {
        snapshot.profiles.iter().any(|profile| {
            profile.profile_id == expected.profile_id && profile.version >= expected.version
        })
    })
}

async fn dispatch_live_strategy_request(
    socket_api: &Option<::auto_trader::auto_trader::AutoTraderSocketApi>,
    socket_request: strategy::LiveStrategySocketRequest,
) -> strategy::LiveStrategySocketResponse {
    use strategy::{LiveStrategySocketRequest as Request, LiveStrategySocketResponse as Response};

    match socket_request {
        Request::ReportDecision(report) => match socket_api {
            Some(socket_api) => match socket_api.report_decision(report).await {
                Ok(status) if (200..300).contains(&status) => Response::DecisionAccepted {
                    status,
                    detail: None,
                },
                Ok(status) => Response::Rejected {
                    status,
                    detail: "AutoTrader rejected the live decision".into(),
                },
                Err((status, detail)) => Response::Rejected { status, detail },
            },
            None => Response::Rejected {
                status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                detail: "AutoTrader decision handler is unavailable".into(),
            },
        },
        Request::ReportDiagnostic(diagnostic) => match socket_api {
            Some(socket_api) => match socket_api.report_worker_diagnostic(diagnostic).await {
                Ok(status) if (200..300).contains(&status) => Response::DecisionAccepted {
                    status,
                    detail: None,
                },
                Ok(status) => Response::Rejected {
                    status,
                    detail: "AutoTrader rejected the worker diagnostic".into(),
                },
                Err((status, detail)) => Response::Rejected { status, detail },
            },
            None => Response::Rejected {
                status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                detail: "AutoTrader worker diagnostic handler is unavailable".into(),
            },
        },
        Request::UpdateProfiles(_) => Response::Rejected {
            status: StatusCode::BAD_REQUEST.as_u16(),
            detail: "AutoTrader accepts decision reports, not profile updates".into(),
        },
    }
}

async fn dispatch_route(
    router: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<BrowserRouteResponse> {
    let started_at = std::time::Instant::now();
    let method = Method::from_bytes(method.as_bytes()).context("invalid HTTP method")?;
    if !is_allowed_route(&method, path) {
        bail!("unsupported AutoTrader RSocket route: {method} {path}");
    }
    let body = body
        .map(|value| serde_json::to_vec(&value))
        .transpose()?
        .unwrap_or_default();
    if body.len() > MAX_REQUEST_BODY_BYTES {
        return Ok(BrowserRouteResponse {
            status: StatusCode::PAYLOAD_TOO_LARGE.as_u16(),
            body: RawValue::from_string(serde_json::to_string(
                "AutoTrader request body is too large",
            )?)?,
        });
    }
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method.clone())
                .uri(path)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))?,
        )
        .await?;
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), MAX_RESPONSE_BODY_BYTES).await?;
    let body = serde_json::from_slice::<Box<RawValue>>(&bytes).unwrap_or_else(|_| {
        let encoded = serde_json::to_string(&String::from_utf8_lossy(&bytes))
            .expect("a string can always be serialized as JSON");
        RawValue::from_string(encoded).expect("serialized JSON strings are valid raw JSON")
    });
    let elapsed = started_at.elapsed();
    if elapsed >= std::time::Duration::from_millis(250) {
        ::auto_trader::service_log!(
            "WARN",
            "Slow AutoTrader RSocket route: {} {} completed in {} ms with status {}",
            method,
            path,
            elapsed.as_millis(),
            status,
        );
    }
    Ok(BrowserRouteResponse { status, body })
}

async fn build_snapshot(router: &Router) -> anyhow::Result<Value> {
    let status = dispatch_route(router, "GET", "/positions/auto-trader", None).await?;
    let activity = dispatch_route(router, "GET", "/positions/auto-trader/activity", None).await?;
    let parameters =
        dispatch_route(router, "GET", "/positions/auto-trader/parameters", None).await?;
    let dated_carry =
        dispatch_route(router, "GET", "/positions/auto-trader/dated-carry", None).await?;
    Ok(serde_json::json!({
        "status": serde_json::from_str::<Value>(status.body.get())?,
        "activity": serde_json::from_str::<Value>(activity.body.get())?,
        "parameters": serde_json::from_str::<Value>(parameters.body.get())?,
        "dated_carry": serde_json::from_str::<Value>(dated_carry.body.get())?,
        "execution_audit": { "items": [], "nextCursor": null },
    }))
}

fn is_allowed_route(method: &Method, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    matches!(
        (method, path),
        (&Method::GET, "/positions/auto-trader")
            | (&Method::PUT, "/positions/auto-trader")
            | (&Method::PUT, "/positions/auto-trader/entry-pause")
            | (&Method::PUT, "/positions/auto-trader/settings")
            | (&Method::GET, "/positions/auto-trader/portfolio")
            | (&Method::PUT, "/positions/auto-trader/portfolio")
            | (&Method::POST, "/positions/auto-trader/portfolio")
            | (&Method::GET, "/positions/auto-trader/dated-carry")
            | (&Method::PUT, "/positions/auto-trader/dated-carry")
            | (&Method::POST, "/positions/auto-trader/dated-carry")
            | (&Method::GET, "/positions/auto-trader/parameters")
            | (&Method::GET, "/internal/strategy/daily-scan-parameters")
            | (&Method::POST, "/internal/strategy/daily-diagnostics")
            | (&Method::GET, "/positions/auto-trader/activity")
            | (&Method::GET, "/internal/monitoring-metrics")
            | (&Method::GET, "/internal/learning-feedback-queues")
            | (&Method::GET, "/internal/strategy/open-position-counts")
            | (&Method::GET, "/internal/strategy/configured-candidates")
            | (&Method::POST, "/internal/strategy/configured-candidates")
            | (
                &Method::GET,
                "/internal/strategy/configured-candidates/state"
            )
            | (
                &Method::GET,
                "/internal/strategy/configured-candidates/frozen"
            )
            | (
                &Method::GET,
                "/internal/strategy/configured-candidates/paper-approvals"
            )
            | (
                &Method::POST,
                "/internal/strategy/configured-candidates/paper-parity-gate"
            )
            | (
                &Method::PUT,
                "/internal/strategy/configured-candidates/paper-parity-gate"
            )
            | (
                &Method::POST,
                "/internal/strategy/configured-candidates/rollback"
            )
            | (
                &Method::GET,
                "/internal/strategy/configured-candidates/observations"
            )
    )
}

pub async fn serve(
    router: Router,
    address: String,
    socket_api: ::auto_trader::auto_trader::AutoTraderSocketApi,
) -> anyhow::Result<()> {
    ::auto_trader::service_log!("INFO", "AutoTrader RSocket API listening on ws://{address}");
    let snapshot_cache = SnapshotResponseCache::default();
    let status_cache = SnapshotResponseCache::default();
    RSocketFactory::receive()
        .transport(WebsocketServerTransport::from(address))
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(AutoTraderResponder(
                router.clone(),
                Some(socket_api.clone()),
                snapshot_cache.clone(),
                status_cache.clone(),
            )))
        }))
        .serve()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, routing::get};

    async fn status() -> Json<Value> {
        Json(serde_json::json!({ "enabled": true }))
    }

    #[tokio::test]
    async fn raw_live_decision_transport_requires_autotrader_handler() {
        let report = strategy::LiveStrategyDecisionReport {
            contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "forged-event".into(),
            event_identity_version: strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            episode_id: "forged-episode".into(),
            strategy: strategy::Strategy::LiveMomentum,
            symbol: "BTC-USDT".into(),
            profile_id: "forged-profile".into(),
            profile_version: 1,
            parameter_hash: "forged-profile".into(),
            event_time_ms: 1_800_000_000_000,
            decision: strategy::LiveStrategyDecision::Enter,
            reason: None,
            walk_forward_evidence: None,
            signal: strategy::StrategyMarketSignal::default(),
            structure_evidence: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let response = dispatch_live_strategy_request(
            &None,
            strategy::LiveStrategySocketRequest::ReportDecision(report),
        )
        .await;
        assert!(matches!(
            response,
            strategy::LiveStrategySocketResponse::Rejected { status: 503, .. }
        ));
    }

    async fn echo_payload(Json(payload): Json<Value>) -> Json<Value> {
        Json(payload)
    }

    #[tokio::test]
    async fn dispatches_allowed_request_response_route_and_preserves_json() {
        let router = Router::new().route("/positions/auto-trader/activity", get(status));
        let response = dispatch_route(&router, "GET", "/positions/auto-trader/activity", None)
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(
            serde_json::from_str::<Value>(response.body.get()).unwrap(),
            serde_json::json!({ "enabled": true })
        );
    }

    #[tokio::test]
    async fn decodes_live_strategy_request_directly_and_keeps_browser_route_fallback() {
        let responder = AutoTraderResponder(
            Router::new(),
            None,
            SnapshotResponseCache::default(),
            SnapshotResponseCache::default(),
        );
        let request = strategy::LiveStrategySocketRequest::ReportDiagnostic(
            strategy::LiveStrategyWorkerDiagnostic {
                contract_version: 1,
                event_id: "event-1".into(),
                strategy: strategy::Strategy::LiveMomentum,
                symbol: "BTC-USDT".into(),
                profile_id: None,
                event_time_ms: 1,
                reason: "test diagnostic".into(),
            },
        );
        let payload = Payload::builder()
            .set_data(serde_json::to_vec(&request).unwrap())
            .build();

        let response = responder.request_response(payload).await.unwrap().unwrap();
        let response: strategy::LiveStrategySocketResponse =
            serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(
            response,
            strategy::LiveStrategySocketResponse::Rejected {
                status: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                detail: "AutoTrader worker diagnostic handler is unavailable".into(),
            }
        );

        let router = Router::new().route("/positions/auto-trader/activity", get(status));
        let browser_request = serde_json::json!({
            "method": "GET",
            "path": "/positions/auto-trader/activity"
        });
        let payload = Payload::builder()
            .set_data(serde_json::to_vec(&browser_request).unwrap())
            .build();
        let response = AutoTraderResponder(
            router,
            None,
            SnapshotResponseCache::default(),
            SnapshotResponseCache::default(),
        )
        .request_response(payload)
        .await
        .unwrap()
        .unwrap();
        let response: Value = serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(response["status"], 200);
        assert_eq!(response["body"]["enabled"], true);
    }

    #[tokio::test]
    async fn dispatch_route_accepts_large_decision_parameter_responses() {
        const RESPONSE_BYTES: usize = 9 * 1024 * 1024;
        let router = Router::new().route(
            "/positions/auto-trader/activity",
            get(|| async { axum::body::Body::from(vec![b'x'; RESPONSE_BYTES]) }),
        );

        let response = dispatch_route(&router, "GET", "/positions/auto-trader/activity", None)
            .await
            .unwrap();

        assert_eq!(response.status, StatusCode::OK.as_u16());
        // Non-JSON response bodies are represented by the route contract as a
        // JSON string, so the serialized RawValue includes the surrounding quotes.
        assert_eq!(response.body.get().len(), RESPONSE_BYTES + 2);
        assert_eq!(
            serde_json::from_str::<String>(response.body.get())
                .unwrap()
                .len(),
            RESPONSE_BYTES
        );
    }

    #[tokio::test]
    async fn dispatches_durable_entry_pause_mutation_over_rsocket() {
        let router = Router::new().route(
            "/positions/auto-trader/entry-pause",
            axum::routing::put(echo_payload),
        );
        let body = serde_json::json!({ "paused": true });

        let response = dispatch_route(
            &router,
            "PUT",
            "/positions/auto-trader/entry-pause",
            Some(body.clone()),
        )
        .await
        .unwrap();

        assert_eq!(response.status, StatusCode::OK.as_u16());
        assert_eq!(
            serde_json::from_str::<Value>(response.body.get()).unwrap(),
            body
        );
    }

    #[tokio::test]
    async fn refuses_operations_and_routes_outside_the_allowlist() {
        let router = Router::new();
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/learning-summary"
        ));
        assert!(
            dispatch_route(&router, "GET", "/health", None)
                .await
                .is_err()
        );
        assert!(
            dispatch_route(&router, "POST", "/positions/auto-trader", None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn dispatches_mutation_body_and_preserves_the_route_response() {
        let router = Router::new().route(
            "/positions/auto-trader/settings",
            axum::routing::put(echo_payload),
        );
        let payload = serde_json::json!({ "symbol": "BTC-USDT", "side": "buy" });
        let response = dispatch_route(
            &router,
            "PUT",
            "/positions/auto-trader/settings",
            Some(payload.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(
            serde_json::from_str::<Value>(response.body.get()).unwrap(),
            payload
        );
    }

    #[tokio::test]
    async fn dispatches_dated_carry_close_post() {
        let router = Router::new().route(
            "/positions/auto-trader/dated-carry",
            axum::routing::post(echo_payload),
        );
        let payload = serde_json::json!({ "future_symbol": "BTCUSDT_270326" });
        let response = dispatch_route(
            &router,
            "POST",
            "/positions/auto-trader/dated-carry",
            Some(payload.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(response.body.get())
                .expect("valid response JSON"),
            payload
        );
    }

    #[test]
    fn scout_contract_accepts_activity_and_parameter_reads_only_after_path_validation() {
        assert!(is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/activity"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/trade-price-path?trade_id=t"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/dated-carry/path?future_symbol=BTCUSDT_261225&entry_ms=1"
        ));
        assert!(!is_allowed_route(
            &Method::POST,
            "/positions/auto-trader/trade-price-path/what-if"
        ));
        assert!(is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/parameters"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/audit?stage=decision&limit=10"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/execution-audit?execution=true&limit=10"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/funnel"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/positions/auto-trader/missed-opportunity-bands"
        ));
        assert!(!is_allowed_route(&Method::GET, "/health"));
    }

    #[test]
    fn qepr_candidate_management_routes_are_explicitly_allowlisted() {
        assert!(is_allowed_route(
            &Method::GET,
            "/internal/strategy/configured-candidates"
        ));
        assert!(is_allowed_route(
            &Method::POST,
            "/internal/strategy/configured-candidates"
        ));
        assert!(is_allowed_route(
            &Method::GET,
            "/internal/strategy/configured-candidates/state"
        ));
        assert!(is_allowed_route(
            &Method::GET,
            "/internal/strategy/configured-candidates/frozen"
        ));
        assert!(is_allowed_route(
            &Method::GET,
            "/internal/strategy/configured-candidates/paper-approvals"
        ));
        assert!(is_allowed_route(
            &Method::POST,
            "/internal/strategy/configured-candidates/paper-parity-gate"
        ));
        assert!(is_allowed_route(
            &Method::PUT,
            "/internal/strategy/configured-candidates/paper-parity-gate"
        ));
        assert!(!is_allowed_route(
            &Method::DELETE,
            "/internal/strategy/configured-candidates/paper-parity-gate"
        ));
        assert!(!is_allowed_route(
            &Method::GET,
            "/internal/strategy/configured-candidates/unknown"
        ));
    }

    #[test]
    fn portfolio_revision_reads_activation_and_rollback_are_allowlisted() {
        let path = "/positions/auto-trader/portfolio";
        assert!(is_allowed_route(&Method::GET, path));
        assert!(is_allowed_route(&Method::PUT, path));
        assert!(is_allowed_route(&Method::POST, path));
        assert!(!is_allowed_route(&Method::DELETE, path));
    }

    #[tokio::test]
    async fn snapshot_contains_service_owned_auto_trader_state() {
        let router = Router::new()
            .route(
                "/positions/auto-trader",
                get(|| async { axum::Json(serde_json::json!({"enabled": true})) }),
            )
            .route(
                "/positions/auto-trader/activity",
                get(|| async { axum::Json(serde_json::json!({"orders": []})) }),
            )
            .route(
                "/positions/auto-trader/parameters",
                get(|| async { axum::Json(serde_json::json!({"thresholds": []})) }),
            )
            .route(
                "/positions/auto-trader/dated-carry",
                get(|| async { axum::Json(serde_json::json!({"positions": []})) }),
            );
        let snapshot = build_snapshot(&router).await.unwrap();
        assert_eq!(snapshot["status"]["enabled"], true);
        assert_eq!(snapshot["activity"]["orders"], serde_json::json!([]));
        assert_eq!(snapshot["parameters"]["thresholds"], serde_json::json!([]));
        assert_eq!(snapshot["dated_carry"]["positions"], serde_json::json!([]));
        assert!(snapshot["execution_audit"]["items"].is_array());
    }

    #[tokio::test]
    async fn concurrent_snapshot_clients_share_one_in_flight_build() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = SnapshotResponseCache::default();
        let builds = Arc::new(AtomicUsize::new(0));
        let clients = (0..24)
            .map(|_| {
                let cache = cache.clone();
                let builds = Arc::clone(&builds);
                tokio::spawn(async move {
                    cache
                        .get_or_build(|| async move {
                            builds.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Ok(Bytes::from_static(b"same-snapshot"))
                        })
                        .await
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();

        let responses = futures_util::future::join_all(clients).await;
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert!(
            responses
                .into_iter()
                .all(|response| response.unwrap().as_ref() == b"same-snapshot")
        );
    }

    #[tokio::test]
    async fn concurrent_status_clients_share_one_short_lived_route_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let reads = Arc::new(AtomicUsize::new(0));
        let handler_reads = Arc::clone(&reads);
        let router = Router::new().route(
            "/positions/auto-trader",
            get(move || {
                let reads = Arc::clone(&handler_reads);
                async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let count = reads.fetch_add(1, Ordering::SeqCst) + 1;
                    axum::Json(serde_json::json!({"read": count}))
                }
            }),
        );
        let responder = Arc::new(AutoTraderResponder(
            router,
            None,
            SnapshotResponseCache::default(),
            SnapshotResponseCache::default(),
        ));
        let clients = (0..24)
            .map(|_| {
                let responder = Arc::clone(&responder);
                tokio::spawn(async move {
                    let payload = Payload::builder()
                        .set_data(
                            serde_json::to_vec(&serde_json::json!({
                                "method": "GET",
                                "path": "/positions/auto-trader"
                            }))
                            .unwrap(),
                        )
                        .build();
                    let response = responder.request_response(payload).await.unwrap().unwrap();
                    serde_json::from_slice::<Value>(response.data().unwrap()).unwrap()
                })
            })
            .collect::<Vec<_>>();

        let responses = futures_util::future::join_all(clients).await;
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(responses.into_iter().all(|response| {
            let response = response.unwrap();
            response["status"] == 200 && response["body"]["read"] == 1
        }));
    }

    #[tokio::test]
    async fn request_response_returns_snapshot_for_the_supported_route() {
        let router = Router::new()
            .route(
                "/positions/auto-trader",
                get(|| async { axum::Json(serde_json::json!({"enabled": true})) }),
            )
            .route(
                "/positions/auto-trader/activity",
                get(|| async { axum::Json(serde_json::json!({"orders": []})) }),
            )
            .route(
                "/positions/auto-trader/parameters",
                get(|| async { axum::Json(serde_json::json!({"thresholds": []})) }),
            )
            .route(
                "/positions/auto-trader/dated-carry",
                get(|| async { axum::Json(serde_json::json!({"positions": []})) }),
            );
        let responder = AutoTraderResponder(
            router,
            None,
            SnapshotResponseCache::default(),
            SnapshotResponseCache::default(),
        );
        let payload = Payload::builder()
            .set_data(
                serde_json::to_vec(&serde_json::json!({
                    "route": "autotrader:snapshot"
                }))
                .unwrap(),
            )
            .build();
        let first = responder.request_response(payload).await.unwrap().unwrap();
        let message: Value = serde_json::from_slice(first.data().unwrap()).unwrap();
        assert_eq!(message["type"], "snapshot");
        assert_eq!(message["state"]["status"]["enabled"], true);
    }

    #[test]
    fn async_profile_refresh_rejects_snapshot_older_than_its_notification() {
        let notification = strategy::LearningProfileUpdated {
            profiles: vec![strategy::LearningProfileVersion {
                profile_id: "profile-a".into(),
                version: 8,
            }],
        };
        let stale: strategy::LearnedProfileSnapshot = serde_json::from_value(serde_json::json!({
            "profiles": [{"profile_id":"profile-a","version":7,"symbol":"BTC-USDT","strategy":"live-momentum","parameters":{}}],
            "strategy_size_multipliers": {}
        }))
        .unwrap();
        let current: strategy::LearnedProfileSnapshot = serde_json::from_value(serde_json::json!({
            "profiles": [{"profile_id":"profile-a","version":8,"symbol":"BTC-USDT","strategy":"live-momentum","parameters":{}}],
            "strategy_size_multipliers": {}
        }))
        .unwrap();
        assert!(!snapshot_satisfies_notification(&notification, &stale));
        assert!(snapshot_satisfies_notification(&notification, &current));
    }
}
