use anyhow::Context;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use rsocket_rust::{Client, prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::pin::Pin;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::Duration,
};

const PAPER_EXCHANGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PAPER_EXCHANGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const PAPER_EXCHANGE_DISPLAY_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const PAPER_EXCHANGE_DISPLAY_REQUEST_TIMEOUT: Duration = Duration::from_millis(1_000);

#[derive(Serialize)]
struct PaperExchangeRequest {
    method: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<Value>,
}

#[derive(Deserialize)]
struct PaperExchangeResponse {
    status: u16,
    body: Value,
}

fn paper_exchange_clients() -> &'static StdMutex<HashMap<String, Arc<Client>>> {
    static CLIENTS: OnceLock<StdMutex<HashMap<String, Arc<Client>>>> = OnceLock::new();
    CLIENTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

#[cfg(feature = "test-support")]
pub(crate) fn clear_paper_exchange_client_for_tests() {
    paper_exchange_clients()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

fn default_paper_exchange_endpoint() -> String {
    std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10006".to_owned())
}

async fn get_paper_exchange_client(endpoint: &str) -> anyhow::Result<Arc<Client>> {
    get_paper_exchange_client_with_timeout(endpoint, PAPER_EXCHANGE_CONNECT_TIMEOUT).await
}

async fn get_paper_exchange_client_with_timeout(
    endpoint: &str,
    connect_timeout: Duration,
) -> anyhow::Result<Arc<Client>> {
    if let Some(client) = paper_exchange_clients()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }
    let connected = tokio::time::timeout(
        connect_timeout,
        RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start(),
    )
    .await
    .with_context(|| format!("timed out connecting to Paper Exchange at {endpoint}"))?
    .with_context(|| format!("could not connect to Paper Exchange at {endpoint}"))?;
    let connected = Arc::new(connected);
    let mut clients = paper_exchange_clients()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    Ok(clients
        .entry(endpoint.to_owned())
        .or_insert(connected)
        .clone())
}

fn invalidate_paper_exchange_client(endpoint: &str, failed_client: &Arc<Client>) {
    let mut clients = paper_exchange_clients()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if clients
        .get(endpoint)
        .is_some_and(|current| Arc::ptr_eq(current, failed_client))
    {
        clients.remove(endpoint);
    }
}

async fn paper_exchange_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    paper_exchange_request_at(&default_paper_exchange_endpoint(), method, path, body).await
}

async fn paper_exchange_request_at(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    paper_exchange_request_at_with_timeout(
        endpoint,
        method,
        path,
        body,
        PAPER_EXCHANGE_CONNECT_TIMEOUT,
        PAPER_EXCHANGE_REQUEST_TIMEOUT,
    )
    .await
}

async fn paper_exchange_request_at_with_timeout(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    connect_timeout: Duration,
    request_timeout: Duration,
) -> anyhow::Result<Value> {
    let client = get_paper_exchange_client_with_timeout(endpoint, connect_timeout).await?;
    let request = PaperExchangeRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        body,
    };
    let response = tokio::time::timeout(
        request_timeout,
        client.request_response(
            Payload::builder()
                .set_data(serde_json::to_vec(&request)?)
                .build(),
        ),
    )
    .await;
    let reply = match response {
        Ok(Ok(Some(reply))) => reply,
        Ok(Ok(None)) => {
            invalidate_paper_exchange_client(&endpoint, &client);
            anyhow::bail!("Paper Exchange returned an empty response");
        }
        Ok(Err(error)) => {
            invalidate_paper_exchange_client(endpoint, &client);
            return Err(error).context("Paper Exchange RSocket request failed");
        }
        Err(_) => {
            invalidate_paper_exchange_client(endpoint, &client);
            anyhow::bail!(
                "Paper Exchange {method} {path} RSocket request timed out after {request_timeout:?}"
            );
        }
    };
    let response: PaperExchangeResponse = serde_json::from_slice(
        reply
            .data()
            .context("Paper Exchange response had no data")?
            .as_ref(),
    )
    .context("Paper Exchange response was invalid")?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Paper Exchange returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub(super) async fn paper_exchange_get(path: &str) -> anyhow::Result<Value> {
    paper_exchange_request("GET", path, None).await
}

pub(super) async fn paper_exchange_get_at(endpoint: &str, path: &str) -> anyhow::Result<Value> {
    paper_exchange_request_at(endpoint, "GET", path, None).await
}

/// Best-effort display enrichment must not hold an otherwise valid position
/// snapshot behind the longer execution-path Paper Exchange deadline.
pub(super) async fn paper_exchange_display_get_at(
    endpoint: &str,
    path: &str,
) -> anyhow::Result<Value> {
    paper_exchange_request_at_with_timeout(
        endpoint,
        "GET",
        path,
        None,
        PAPER_EXCHANGE_DISPLAY_CONNECT_TIMEOUT,
        PAPER_EXCHANGE_DISPLAY_REQUEST_TIMEOUT,
    )
    .await
}

pub(super) async fn paper_exchange_display_get(path: &str) -> anyhow::Result<Value> {
    paper_exchange_display_get_at(&default_paper_exchange_endpoint(), path).await
}

pub(super) async fn paper_exchange_post(path: &str, body: Value) -> anyhow::Result<Value> {
    paper_exchange_request("POST", path, Some(body)).await
}

pub(super) async fn paper_exchange_post_at(
    endpoint: &str,
    path: &str,
    body: Value,
) -> anyhow::Result<Value> {
    paper_exchange_request_at(endpoint, "POST", path, Some(body)).await
}

pub(super) async fn paper_exchange_market_mark_stream(
    symbol: &str,
) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<Bytes>> + Send>>> {
    paper_exchange_market_mark_stream_at(&default_paper_exchange_endpoint(), symbol).await
}

pub(super) async fn paper_exchange_market_mark_stream_at(
    endpoint: &str,
    symbol: &str,
) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<Bytes>> + Send>>> {
    let client = get_paper_exchange_client(endpoint).await?;
    let endpoint = endpoint.to_owned();
    let request = Payload::builder()
        .set_data(serde_json::to_vec(
            &serde_json::json!({ "symbol": symbol }),
        )?)
        .build();
    let source = client.request_stream(request);
    Ok(Box::pin(source.map(move |item| {
        let _client = &client;
        item.map_err(|error| {
            invalidate_paper_exchange_client(&endpoint, &client);
            anyhow::Error::from(error)
        })
        .and_then(|payload| {
            payload.data().cloned().ok_or_else(|| {
                anyhow::anyhow!("Paper Exchange market mark stream returned an empty payload")
            })
        })
    })))
}

#[cfg(all(test, feature = "test-support"))]
mod endpoint_tests {
    use super::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;

    struct EndpointResponder(&'static str);

    #[rsocket_rust::async_trait]
    impl RSocket for EndpointResponder {
        async fn metadata_push(&self, _: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn fire_and_forget(&self, _: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn request_response(&self, _: Payload) -> rsocket_rust::Result<Option<Payload>> {
            let response = serde_json::json!({"status":200,"body":{"endpoint":self.0}});
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response).unwrap())
                    .build(),
            ))
        }

        fn request_stream(&self, _: Payload) -> Flux<rsocket_rust::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }

        fn request_channel(
            &self,
            _: Flux<rsocket_rust::Result<Payload>>,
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
        let server_task = tokio::spawn(async move {
            server
                .serve()
                .await
                .expect("Paper Exchange endpoint test server remains available");
        });
        (format!("ws://{address}"), server_task)
    }

    #[tokio::test]
    async fn explicit_endpoints_use_independent_paper_exchange_clients() {
        clear_paper_exchange_client_for_tests();
        let (first_endpoint, first_server) = start_endpoint("arm-a").await;
        let (second_endpoint, second_server) = start_endpoint("arm-b").await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert_eq!(
            paper_exchange_get_at(&first_endpoint, "/internal/mark")
                .await
                .unwrap()["endpoint"],
            "arm-a"
        );
        assert_eq!(
            paper_exchange_get_at(&second_endpoint, "/internal/mark")
                .await
                .unwrap()["endpoint"],
            "arm-b"
        );
        assert_eq!(paper_exchange_clients().lock().unwrap().len(), 2);

        first_server.abort();
        second_server.abort();
        clear_paper_exchange_client_for_tests();
    }

    #[test]
    fn display_reads_have_shorter_deadlines_than_execution_requests() {
        assert!(PAPER_EXCHANGE_DISPLAY_CONNECT_TIMEOUT < PAPER_EXCHANGE_CONNECT_TIMEOUT);
        assert!(PAPER_EXCHANGE_DISPLAY_REQUEST_TIMEOUT < PAPER_EXCHANGE_REQUEST_TIMEOUT);
        assert_eq!(
            PAPER_EXCHANGE_DISPLAY_CONNECT_TIMEOUT,
            Duration::from_millis(500)
        );
        assert_eq!(
            PAPER_EXCHANGE_DISPLAY_REQUEST_TIMEOUT,
            Duration::from_millis(1_000)
        );
    }
}
