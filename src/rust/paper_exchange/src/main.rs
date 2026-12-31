mod logging;
#[path = "../../service_docs.rs"]
mod service_docs;
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    response::Response,
    routing::{any, get},
};
use paper_exchange::rsocket_adapter::PaperExchangeRSocketResponder;
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::{WebsocketClientTransport, WebsocketServerTransport};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[derive(Clone)]
struct GatewayState {
    position_management_rsocket: String,
    allowed_prefixes: Arc<Vec<String>>,
}
async fn proxy(
    State(state): State<GatewayState>,
    request: Request<Body>,
) -> Result<Response, StatusCode> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    if !state
        .allowed_prefixes
        .iter()
        .any(|prefix| path == prefix || path.starts_with(&format!("{prefix}/")))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let body = axum::body::to_bytes(body, 16 * 1024 * 1024)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let body = if body.is_empty() {
        None
    } else {
        Some(
            serde_json::from_slice::<serde_json::Value>(&body)
                .map_err(|_| StatusCode::BAD_REQUEST)?,
        )
    };
    let request = PositionManagementRequest {
        method: parts.method.to_string(),
        path: parts.uri.to_string(),
        body,
    };
    let client = RSocketFactory::connect()
        .transport(WebsocketClientTransport::from(
            state.position_management_rsocket.as_str(),
        ))
        .acceptor(Box::new(|| Box::new(EchoRSocket)))
        .start()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let reply = client
        .request_response(
            Payload::builder()
                .set_data(serde_json::to_vec(&request).map_err(|_| StatusCode::BAD_REQUEST)?)
                .build(),
        )
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?
        .ok_or(StatusCode::BAD_GATEWAY)?;
    let data = reply.data().ok_or(StatusCode::BAD_GATEWAY)?;
    let response: PositionManagementResponse =
        serde_json::from_slice(data).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut outgoing = Response::new(Body::from(
        serde_json::to_vec(&response.body).map_err(|_| StatusCode::BAD_GATEWAY)?,
    ));
    *outgoing.status_mut() =
        StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY);
    outgoing.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        "application/json".parse().unwrap(),
    );
    Ok(outgoing)
}

#[derive(Deserialize, Serialize)]
struct PositionManagementRequest {
    method: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct PositionManagementResponse {
    status: u16,
    body: serde_json::Value,
}
// The default Tokio worker count follows the host's reported CPU count. In
// Docker Desktop/WSL that can be hundreds even though this service has a
// 256 MiB memory limit, so keep the async scheduler explicitly bounded.
#[tokio::main(worker_threads = 4)]
async fn main() -> anyhow::Result<()> {
    let market = paper_exchange::market_data::MarketData::new();
    let gateway_state = GatewayState {
        position_management_rsocket: std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
            .unwrap_or_else(|_| "ws://127.0.0.1:10005".to_owned()),
        allowed_prefixes: Arc::new(vec![
            "/positions/orders".to_owned(),
            "/positions/vwap".to_owned(),
            "/positions/twap".to_owned(),
            "/positions/close-profitable".to_owned(),
            "/positions/barriers".to_owned(),
        ]),
    };
    let gateway = Router::new().fallback(any(proxy)).with_state(gateway_state);
    let market_routes = paper_exchange::market_data::router(Arc::clone(&market));
    let order_routes = paper_exchange::orders_api::router(Arc::clone(&market))?;
    let application_router = Router::new()
        .merge(gateway)
        .merge(paper_exchange::vwap_api::router())
        .merge(order_routes.clone())
        .merge(market_routes.clone());
    start_paper_exchange_rsocket(application_router, Arc::clone(&market));
    let app = Router::new()
        .merge(service_docs::routes(
            "Paper Exchange",
            &[("/health", &["get"])],
        ))
        .route("/health", get(|| async { "ok" }))
        .route("/process-cpu-seconds", get(process_cpu_seconds))
        .route("/process-memory-bytes", get(process_memory_bytes));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", 3003)).await?;
    crate::service_log!(
        "INFO",
        "Paper Exchange service listening on http://0.0.0.0:3003"
    );
    axum::serve(listener, app).await?;
    Ok(())
}

fn start_paper_exchange_rsocket(
    router: Router,
    market: Arc<paper_exchange::market_data::MarketData>,
) {
    let port = std::env::var("PAPER_EXCHANGE_RSOCKET_PORT").unwrap_or_else(|_| "10006".to_owned());
    tokio::spawn(async move {
        let address = format!("0.0.0.0:{port}");
        crate::service_log!(
            "INFO",
            "Paper Exchange RSocket server listening on ws://{address}"
        );
        if let Err(error) = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(PaperExchangeRSocketResponder::new(
                    router.clone(),
                    Arc::clone(&market),
                )))
            }))
            .serve()
            .await
        {
            crate::service_log!("ERROR", "Paper Exchange RSocket server stopped: {error:#}");
        }
    });
}
async fn process_memory_bytes() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .map(|kilobytes| (kilobytes * 1024).to_string())
        .unwrap_or_else(|| "0".to_owned())
}

async fn process_cpu_seconds() -> String {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields = stat
        .rsplit_once(')')
        .map(|(_, fields)| fields)
        .unwrap_or("");
    let values: Vec<u64> = fields
        .split_whitespace()
        .filter_map(|value| value.parse().ok())
        .collect();
    values
        .get(11)
        .zip(values.get(12))
        .map(|(user, system)| (*user + *system) as f64 / 100.0)
        .unwrap_or(0.0)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn process_metrics_return_numeric_values() {
        assert!(process_memory_bytes().await.parse::<u64>().is_ok());
        assert!(
            process_cpu_seconds()
                .await
                .parse::<f64>()
                .unwrap()
                .is_finite()
        );
    }
    #[tokio::test]
    async fn proxy_rejects_paths_outside_allowlist() {
        let state = GatewayState {
            position_management_rsocket: "ws://127.0.0.1:1".into(),
            allowed_prefixes: Arc::new(vec!["/positions/orders".into()]),
        };
        let request = Request::builder()
            .uri("/private")
            .body(Body::empty())
            .unwrap();
        assert!(matches!(
            proxy(State(state), request).await,
            Err(StatusCode::NOT_FOUND)
        ));
    }

    #[tokio::test]
    async fn paper_exchange_rsocket_dispatches_json_rpc_to_application_router() {
        let router = Router::new().route(
            "/positions/orders",
            get(|| async { axum::Json(serde_json::json!({ "orders": [] })) }),
        );
        let responder = PaperExchangeRSocketResponder::new(
            router,
            paper_exchange::market_data::MarketData::new(),
        );
        let request = Payload::builder()
            .set_data(
                serde_json::to_vec(&PositionManagementRequest {
                    method: "GET".into(),
                    path: "/positions/orders".into(),
                    body: None,
                })
                .unwrap(),
            )
            .build();
        let response = responder.request_response(request).await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(response["status"], 200);
        assert_eq!(response["body"]["orders"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn paper_exchange_rsocket_allows_read_only_financial_and_market_mark_routes() {
        let router = Router::new()
            .route(
                "/internal/financial/evidence",
                get(|| async { axum::Json(serde_json::json!({"events": []})) }),
            )
            .route(
                "/internal/financial/fee-schedules",
                get(|| async { axum::Json(serde_json::json!({"schedules": []})) }),
            );
        let router = router.route(
            "/internal/financial/settled-executions",
            get(|| async {
                axum::Json(serde_json::json!({
                    "evidence_kind":"paper_exchange_settled_execution_exact_id_lookup",
                    "executions":[]
                }))
            }),
        );
        let router = router.route(
            "/internal/market-mark-evidence",
            get(|| async {
                axum::Json(serde_json::json!({
                    "evidence": [],
                    "next_cursor": null,
                    "has_more": false,
                    "contract_version": 1,
                    "retention_ms": 1_800_000,
                    "sample_interval_ms": 10_000,
                    "freshness_max_age_ms": 5_000
                }))
            }),
        );
        let responder = PaperExchangeRSocketResponder::new(
            router,
            paper_exchange::market_data::MarketData::new(),
        );
        let request = Payload::builder()
            .set_data(
                serde_json::to_vec(&PositionManagementRequest {
                    method: "GET".into(),
                    path: "/internal/financial/evidence?after_cursor=0&limit=100".into(),
                    body: None,
                })
                .unwrap(),
            )
            .build();
        let response = responder.request_response(request).await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(response["status"], 200);
        assert_eq!(response["body"]["events"], serde_json::json!([]));

        let schedule_request = Payload::builder()
            .set_data(
                serde_json::to_vec(&PositionManagementRequest {
                    method: "GET".into(),
                    path: "/internal/financial/fee-schedules?symbols=BTC-USDT&at_utc_ms=1000"
                        .into(),
                    body: None,
                })
                .unwrap(),
            )
            .build();
        let schedule_response = responder
            .request_response(schedule_request)
            .await
            .unwrap()
            .unwrap();
        let schedule_body: serde_json::Value =
            serde_json::from_slice(schedule_response.data().unwrap()).unwrap();
        assert_eq!(schedule_body["status"], 200);
        assert_eq!(schedule_body["body"]["schedules"], serde_json::json!([]));

        let execution_request = Payload::builder()
            .set_data(
                serde_json::to_vec(&PositionManagementRequest {
                    method: "GET".into(),
                    path: "/internal/financial/settled-executions?execution_ids=paper-match-1204-0"
                        .into(),
                    body: None,
                })
                .unwrap(),
            )
            .build();
        let execution_response = responder
            .request_response(execution_request)
            .await
            .unwrap()
            .unwrap();
        let execution_body: serde_json::Value =
            serde_json::from_slice(execution_response.data().unwrap()).unwrap();
        assert_eq!(execution_body["status"], 200);
        assert_eq!(
            execution_body["body"]["evidence_kind"],
            "paper_exchange_settled_execution_exact_id_lookup"
        );
        assert_eq!(execution_body["body"]["executions"], serde_json::json!([]));

        let market_mark_request = Payload::builder()
            .set_data(
                serde_json::to_vec(&PositionManagementRequest {
                    method: "GET".into(),
                    path: "/internal/market-mark-evidence?symbol=BTC-USDT&after_cursor=0&limit=500"
                        .into(),
                    body: None,
                })
                .unwrap(),
            )
            .build();
        let market_mark_response = responder
            .request_response(market_mark_request)
            .await
            .unwrap()
            .unwrap();
        let market_mark_body: serde_json::Value =
            serde_json::from_slice(market_mark_response.data().unwrap()).unwrap();
        assert_eq!(market_mark_body["status"], 200);
        assert_eq!(market_mark_body["body"]["evidence"], serde_json::json!([]));
    }
}
