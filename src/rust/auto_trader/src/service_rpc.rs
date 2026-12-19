//! Request-response clients for application services. These calls use RSocket
//! so domain traffic does not depend on the HTTP listener used by browsers and
//! operational tooling.

use anyhow::Context;
use rsocket_rust::{Client, prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::Duration,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcRequest {
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcResponse {
    pub status: u16,
    pub body: Value,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
}

pub async fn request(endpoint: &str, request: &RpcRequest) -> anyhow::Result<RpcResponse> {
    if request.method.eq_ignore_ascii_case("GET")
        && request.path.split('?').next() == Some("/internal/monitoring-metrics")
    {
        return request_with_recovery(
            endpoint,
            request,
            Duration::from_secs(2),
            Duration::from_secs(3),
            2,
        )
        .await
        .context("AutoTrader monitoring metrics RSocket request failed");
    }
    request_with_timeouts(
        endpoint,
        request,
        Duration::from_secs(5),
        Duration::from_secs(10),
    )
    .await
}

async fn request_with_recovery(
    endpoint: &str,
    request: &RpcRequest,
    connect_timeout: Duration,
    response_timeout: Duration,
    attempts: usize,
) -> anyhow::Result<RpcResponse> {
    anyhow::ensure!(
        attempts > 0,
        "RSocket request must allow at least one attempt"
    );
    let mut last_error = None;
    for attempt in 1..=attempts {
        match request_with_timeouts(endpoint, request, connect_timeout, response_timeout).await {
            Ok(response) => return Ok(response),
            Err(error) => {
                if attempt == attempts {
                    crate::service_log!(
                        "ERROR",
                        "AutoTrader RSocket request failed after {attempt} attempts: {error:#}"
                    );
                    return Err(error).with_context(|| {
                        format!("RSocket request failed after {attempt} attempts")
                    });
                }
                crate::service_log!(
                    "WARN",
                    "AutoTrader RSocket attempt {attempt}/{attempts} failed; retrying with a fresh pooled connection: {error:#}"
                );
                last_error = Some(error);
            }
        }
    }
    Err(last_error.expect("attempts is nonzero"))
}

async fn request_with_timeouts(
    endpoint: &str,
    request: &RpcRequest,
    connect_timeout: Duration,
    response_timeout: Duration,
) -> anyhow::Result<RpcResponse> {
    anyhow::ensure!(
        endpoint.starts_with("ws://") || endpoint.starts_with("wss://"),
        "RSocket endpoint must use ws or wss"
    );
    let client = tokio::time::timeout(connect_timeout, pooled_client(endpoint))
        .await
        .with_context(|| {
            format!("application service connection timed out after {connect_timeout:?}")
        })??;
    let response = tokio::time::timeout(
        response_timeout,
        client.request_response(
            Payload::builder()
                .set_data(serde_json::to_vec(request)?)
                .build(),
        ),
    )
    .await;
    let payload = match response {
        Ok(Ok(Some(payload))) => payload,
        Ok(Ok(None)) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("application service returned an empty RSocket response");
        }
        Ok(Err(error)) => {
            invalidate_client(endpoint, &client);
            return Err(error).context("application service RSocket request failed");
        }
        Err(_) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!(
                "application service RSocket request timed out after {response_timeout:?}"
            );
        }
    };
    let bytes = payload
        .data()
        .context("application service RSocket response had no data")?;
    let response: RpcResponse = serde_json::from_slice(bytes.as_ref())
        .context("application service RSocket response was invalid")?;
    Ok(response)
}

pub async fn push_live_profile_set(
    endpoint: &str,
    profile_set: &strategy::LiveStrategyProfileSet,
) -> anyhow::Result<()> {
    let client = tokio::time::timeout(Duration::from_secs(2), pooled_client(endpoint))
        .await
        .context("live worker RSocket connection timed out")??;
    let payload = Payload::builder()
        .set_data(serde_json::to_vec(
            &strategy::LiveStrategySocketRequest::UpdateProfiles(profile_set.clone()),
        )?)
        .build();
    let response = match tokio::time::timeout(
        Duration::from_secs(2),
        client.request_response(payload),
    )
    .await
    {
        Ok(Ok(Some(response))) => response,
        Ok(Ok(None)) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("live worker returned an empty profile acknowledgement");
        }
        Ok(Err(error)) => {
            invalidate_client(endpoint, &client);
            return Err(error).context("live worker RSocket profile push failed");
        }
        Err(_) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("live worker RSocket profile push timed out");
        }
    };
    let result: strategy::LiveStrategySocketResponse = serde_json::from_slice(
        response
            .data()
            .context("live worker profile acknowledgement had no data")?
            .as_ref(),
    )
    .context("live worker profile acknowledgement was invalid")?;
    match result {
        strategy::LiveStrategySocketResponse::ProfilesApplied {
            strategy,
            set_version,
        } if strategy == profile_set.strategy && set_version == profile_set.set_version => Ok(()),
        strategy::LiveStrategySocketResponse::Rejected { status, detail } => {
            anyhow::bail!("live worker rejected profile set with status {status}: {detail}")
        }
        _ => anyhow::bail!("live worker acknowledged the wrong profile set"),
    }
}

type RpcClientPool = HashMap<String, Arc<Client>>;
type RpcConnectionLockPool = HashMap<String, Arc<tokio::sync::Mutex<()>>>;

fn rpc_client_pool() -> &'static StdMutex<RpcClientPool> {
    static CLIENTS: OnceLock<StdMutex<RpcClientPool>> = OnceLock::new();
    CLIENTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn rpc_connection_lock_pool() -> &'static StdMutex<RpcConnectionLockPool> {
    static CONNECTION_LOCKS: OnceLock<StdMutex<RpcConnectionLockPool>> = OnceLock::new();
    CONNECTION_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn rpc_connection_lock(endpoint: &str) -> Arc<tokio::sync::Mutex<()>> {
    rpc_connection_lock_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(endpoint.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

#[cfg(test)]
pub fn clear_rpc_client_pool_for_tests() {
    let _pool_lock = rpc_client_pool_test_lock();
    rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    rpc_connection_lock_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

#[cfg(test)]
fn rpc_client_pool_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| StdMutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn pooled_client(endpoint: &str) -> anyhow::Result<Arc<Client>> {
    if let Some(client) = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }
    // Serialize only cold connection establishment per endpoint. Without
    // this second check under the async lock, a burst of first requests can
    // each open a socket before one winner is installed in the shared pool.
    let connection_lock = rpc_connection_lock(endpoint);
    let _connecting = connection_lock.lock().await;
    if let Some(client) = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }
    let connected = Arc::new(
        RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
            .with_context(|| format!("could not connect to application service at {endpoint}"))?,
    );
    rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(endpoint.to_owned(), Arc::clone(&connected));
    Ok(connected)
}

fn invalidate_client(endpoint: &str, failed_client: &Arc<Client>) {
    let mut clients = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if clients
        .get(endpoint)
        .is_some_and(|client| Arc::ptr_eq(client, failed_client))
    {
        clients.remove(endpoint);
    }
}

pub async fn position_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    let endpoint = std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
        .context("POSITION_MANAGEMENT_RSOCKET_URL is required")?;
    position_request_at(&endpoint, method, path, body).await
}

pub async fn position_request_at(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    request(
        &endpoint,
        &RpcRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
        },
    )
    .await
}

pub async fn position_get(path: &str) -> anyhow::Result<Value> {
    let endpoint = std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
        .context("POSITION_MANAGEMENT_RSOCKET_URL is required")?;
    position_get_at(&endpoint, path).await
}

pub async fn execution_get(path: &str) -> anyhow::Result<Value> {
    let endpoint = std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
        .context("PAPER_EXCHANGE_RSOCKET_URL is required")?;
    execution_get_at(
        &endpoint,
        path,
        Duration::from_secs(5),
        Duration::from_secs(10),
        2,
    )
    .await
}

pub(crate) async fn execution_get_at(
    endpoint: &str,
    path: &str,
    connect_timeout: Duration,
    response_timeout: Duration,
    attempts: usize,
) -> anyhow::Result<Value> {
    let response = request_with_recovery(
        endpoint,
        &RpcRequest {
            method: "GET".into(),
            path: path.into(),
            body: None,
        },
        connect_timeout,
        response_timeout,
        attempts,
    )
    .await
    .context("Paper Exchange market-data RSocket request failed")?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Paper Exchange returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn position_get_at(endpoint: &str, path: &str) -> anyhow::Result<Value> {
    let response = request(
        endpoint,
        &RpcRequest {
            method: "GET".into(),
            path: path.into(),
            body: None,
        },
    )
    .await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

/// Submit a Position Management mutation to an explicit service endpoint.
/// This is additive to the environment-routed helpers and is intended for
/// isolated service instances in deterministic test harnesses.
pub async fn position_send_at(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Value,
) -> anyhow::Result<Value> {
    let response = position_request_at(endpoint, method, path, Some(body)).await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn position_send(method: &str, path: &str, body: Value) -> anyhow::Result<Value> {
    let response = position_request(method, path, Some(body)).await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn insights_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let endpoint = std::env::var("INSIGHTS_RPC_RSOCKET_URL")
        .context("INSIGHTS_RPC_RSOCKET_URL is required")?;
    let response = strategy::request_scout_service_route(
        &endpoint,
        &strategy::ScoutCoordinatorRouteCommand {
            request_id: format!(
                "autotrader-insights-rpc-{}",
                REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            strategy: None,
            method: scout_worker_method(method)?,
            path: path.to_owned(),
            payload: body.unwrap_or(Value::Null),
        },
    )
    .await?;
    Ok(RpcResponse {
        status: response.status,
        body: response.body,
        headers: std::collections::BTreeMap::new(),
    })
}

pub async fn insights_browser_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    let endpoint = std::env::var("INSIGHTS_BROWSER_RSOCKET_URL")
        .context("INSIGHTS_BROWSER_RSOCKET_URL is required")?;
    request(
        &endpoint,
        &RpcRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
        },
    )
    .await
}

fn scout_worker_method(method: &str) -> anyhow::Result<strategy::ScoutWorkerHttpMethod> {
    match method {
        "GET" => Ok(strategy::ScoutWorkerHttpMethod::Get),
        "POST" => Ok(strategy::ScoutWorkerHttpMethod::Post),
        "PUT" => Ok(strategy::ScoutWorkerHttpMethod::Put),
        "DELETE" => Ok(strategy::ScoutWorkerHttpMethod::Delete),
        _ => anyhow::bail!("unsupported Insights service method {method}"),
    }
}

pub async fn learning_request(
    method: strategy::ScoutWorkerHttpMethod,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<strategy::ScoutCoordinatorRouteResult> {
    static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let endpoint =
        std::env::var("LEARNING_RSOCKET_URL").context("LEARNING_RSOCKET_URL is required")?;
    strategy::request_learning_route(
        &endpoint,
        &strategy::ScoutCoordinatorRouteCommand {
            request_id: format!(
                "autotrader-rpc-{}",
                REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            strategy: None,
            method,
            path: path.to_owned(),
            payload: body.unwrap_or(Value::Null),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_contract_round_trips_request_and_response_json() {
        let request = RpcRequest {
            method: "POST".into(),
            path: "/positions/auto-trader/settings".into(),
            body: Some(serde_json::json!({ "symbol": "BTC-USDT" })),
        };
        let encoded = serde_json::to_vec(&request).unwrap();
        assert_eq!(
            serde_json::from_slice::<RpcRequest>(&encoded).unwrap(),
            request
        );
        let response = RpcResponse {
            status: 202,
            body: Value::Null,
            headers: std::collections::BTreeMap::new(),
        };
        assert_eq!(
            serde_json::from_slice::<RpcResponse>(&serde_json::to_vec(&response).unwrap()).unwrap(),
            response
        );
    }

    #[test]
    fn insights_rpc_method_maps_to_scout_coordinator_route_method() {
        assert_eq!(
            scout_worker_method("POST").unwrap(),
            strategy::ScoutWorkerHttpMethod::Post
        );
        assert!(scout_worker_method("PATCH").is_err());
    }

    #[tokio::test]
    async fn rpc_rejects_http_endpoints_before_connecting() {
        let req = RpcRequest {
            method: "GET".into(),
            path: "/positions".into(),
            body: None,
        };
        assert!(request("http://localhost:3002", &req).await.is_err());
    }

    #[tokio::test]
    async fn rpc_reuses_a_pooled_rsocket_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder;

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(request.data().unwrap())?;
                let response = RpcResponse {
                    status: 202,
                    body: serde_json::json!({"path": request.path}),
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                accepted.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(Responder))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        for path in ["/first", "/second"] {
            let response = request(
                &endpoint,
                &RpcRequest {
                    method: "GET".into(),
                    path: path.into(),
                    body: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(response.status, 202);
            assert_eq!(response.body["path"], path);
        }
        assert_eq!(connections.load(Ordering::Relaxed), 1);
        server_task.abort();
    }

    #[tokio::test]
    async fn explicit_position_endpoints_route_request_and_get_to_isolated_clients() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct EndpointResponder(&'static str);

        #[rsocket_rust::async_trait]
        impl RSocket for EndpointResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                payload: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(payload.data().unwrap())?;
                let response = RpcResponse {
                    status: 200,
                    body: serde_json::json!({
                        "endpoint": self.0,
                        "method": request.method,
                        "path": request.path,
                    }),
                    headers: Default::default(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        async fn start_endpoint(label: &'static str) -> (String, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            drop(listener);
            let server = RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(EndpointResponder(label)))));
            (
                format!("ws://{address}"),
                tokio::spawn(async move {
                    server
                        .serve()
                        .await
                        .expect("isolated endpoint server remains available");
                }),
            )
        }

        let (first_endpoint, first_server) = start_endpoint("first").await;
        let (second_endpoint, second_server) = start_endpoint("second").await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        let first = position_request_at(
            &first_endpoint,
            "POST",
            "/positions/isolated",
            Some(serde_json::json!({"arm":"candidate"})),
        )
        .await
        .unwrap();
        assert_eq!(first.body["endpoint"], "first");
        assert_eq!(first.body["method"], "POST");
        assert_eq!(first.body["path"], "/positions/isolated");

        let second = position_get_at(&second_endpoint, "/positions/isolated")
            .await
            .unwrap();
        assert_eq!(second["endpoint"], "second");
        assert_eq!(second["method"], "GET");
        assert_eq!(second["path"], "/positions/isolated");

        let first_read = position_get_at(&first_endpoint, "/positions/isolated")
            .await
            .unwrap();
        assert_eq!(first_read["endpoint"], "first");
        first_server.abort();
        second_server.abort();
    }

    #[tokio::test]
    async fn rpc_coalesces_concurrent_cold_starts_into_one_pooled_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder;

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                payload: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(payload.data().unwrap())?;
                let response = RpcResponse {
                    status: 202,
                    body: serde_json::json!({ "path": request.path }),
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                accepted.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(Responder))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let requests = (0..32).map(|index| {
            let endpoint = endpoint.clone();
            async move {
                request(
                    &endpoint,
                    &RpcRequest {
                        method: "GET".into(),
                        path: format!("/parallel/{index}"),
                        body: None,
                    },
                )
                .await
            }
        });
        let responses = futures_util::future::join_all(requests).await;
        for (index, response) in responses.into_iter().enumerate() {
            let response = response.expect("concurrent pooled request should succeed");
            assert_eq!(response.status, 202);
            assert_eq!(response.body["path"], format!("/parallel/{index}"));
        }
        assert_eq!(connections.load(Ordering::Relaxed), 1);
        server_task.abort();
    }

    #[tokio::test]
    async fn rsocket_timeout_discards_stalled_connection_and_reconnects() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder {
            connection: usize,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                _request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                if self.connection <= 2 {
                    return std::future::pending().await;
                }
                let response = RpcResponse {
                    status: 204,
                    body: Value::Null,
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                let connection = accepted.fetch_add(1, Ordering::Relaxed) + 1;
                Ok(Box::new(Responder { connection }))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let failed = execution_get_at(
            &endpoint,
            "/internal/market-mark?symbol=TRX-USDT",
            Duration::from_secs(1),
            Duration::from_millis(50),
            2,
        )
        .await
        .unwrap_err();
        assert!(format!("{failed:#}").contains("failed after 2 attempts"));
        assert!(format!("{failed:#}").contains("timed out"));
        assert_eq!(connections.load(Ordering::Relaxed), 2);

        let recovered = execution_get_at(
            &endpoint,
            "/internal/market-mark?symbol=TRX-USDT",
            Duration::from_secs(1),
            Duration::from_secs(1),
            2,
        )
        .await
        .unwrap();
        assert_eq!(recovered, Value::Null);
        assert_eq!(connections.load(Ordering::Relaxed), 3);
        server_task.abort();
    }
}
