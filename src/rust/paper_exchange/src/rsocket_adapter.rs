use axum::{Router, body::Body, http::Request};
use futures_util::{StreamExt, TryStreamExt};
use rsocket_rust::prelude::*;
use serde::{Deserialize, Serialize};
use std::{pin::Pin, sync::Arc};
use tower::ServiceExt;

/// Production RSocket adapter for the Paper Exchange HTTP router.
///
/// The adapter intentionally exposes the same request allowlist and stream
/// behavior used by the Paper Exchange service so integration tests can
/// instantiate the production implementation directly.
pub struct PaperExchangeRSocketResponder {
    router: Router,
    market: Arc<crate::market_data::MarketData>,
}

impl PaperExchangeRSocketResponder {
    pub fn new(router: Router, market: Arc<crate::market_data::MarketData>) -> Self {
        Self { router, market }
    }
}

impl RSocket for PaperExchangeRSocketResponder {
    fn metadata_push<'life0, 'async_trait>(
        &'life0 self,
        _request: Payload,
    ) -> Pin<Box<dyn futures_util::Future<Output = anyhow::Result<()>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket metadata push is unsupported")) })
    }

    fn fire_and_forget<'life0, 'async_trait>(
        &'life0 self,
        _request: Payload,
    ) -> Pin<Box<dyn futures_util::Future<Output = anyhow::Result<()>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket fire-and-forget is unsupported")) })
    }

    fn request_response<'life0, 'async_trait>(
        &'life0 self,
        request: Payload,
    ) -> Pin<
        Box<
            dyn futures_util::Future<Output = anyhow::Result<Option<Payload>>>
                + Send
                + 'async_trait,
        >,
    >
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        let router = self.router.clone();
        Box::pin(async move {
            let bytes = request
                .data()
                .ok_or_else(|| anyhow::anyhow!("RSocket request data is required"))?;
            let rpc: PositionManagementRequest = serde_json::from_slice(bytes.as_ref())?;
            let path = rpc.path.split('?').next().unwrap_or(&rpc.path);
            let allowed = [
                "/internal/execution-capabilities",
                "/positions/orders",
                "/positions/vwap",
                "/positions/twap",
                "/positions/barriers",
                "/positions/close-profitable",
                "/internal/financial/evidence",
                "/internal/financial/fee-schedules",
                "/internal/financial/settled-executions",
                "/internal/orders/match",
                "/internal/orders/match/ledger",
                "/internal/market-book",
                "/internal/market-mark",
                "/internal/market-mark-evidence",
                "/internal/insights-inputs",
                "/internal/market-histories",
            ];
            if !allowed
                .iter()
                .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
            {
                anyhow::bail!("unsupported Paper Exchange RSocket path");
            }
            let method = rpc.method.parse::<axum::http::Method>()?;
            let body = rpc
                .body
                .map(|value| serde_json::to_vec(&value))
                .transpose()?
                .unwrap_or_default();
            let request = Request::builder()
                .method(method)
                .uri(&rpc.path)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))?;
            let response = router.oneshot(request).await?;
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
            let body = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_else(|_| {
                serde_json::Value::String(String::from_utf8_lossy(&body).into_owned())
            });
            let bytes = serde_json::to_vec(&serde_json::json!({ "status": status, "body": body }))?;
            Ok(Some(Payload::builder().set_data(bytes).build()))
        })
    }

    fn request_stream(
        &self,
        request: Payload,
    ) -> Pin<Box<dyn futures_util::Stream<Item = Result<Payload, anyhow::Error>> + Send + 'static>>
    {
        let market = Arc::clone(&self.market);
        let symbol = request
            .data()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes.as_ref()).ok())
            .and_then(|value| value.get("symbol")?.as_str().map(str::to_owned));
        let updates = async move {
            let symbol =
                symbol.ok_or_else(|| anyhow::anyhow!("market mark stream requires symbol"))?;
            let receiver = market.subscribe_executable_marks(&symbol).await?;
            let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
                loop {
                    match receiver.recv().await {
                        Ok(mark) => {
                            let payload = serde_json::to_vec(&mark)
                                .map(|bytes| Payload::builder().set_data(bytes).build())
                                .map_err(anyhow::Error::from);
                            return Some((payload, receiver));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    }
                }
            });
            Ok::<_, anyhow::Error>(stream)
        };
        Box::pin(futures_util::stream::once(updates).try_flatten())
    }

    fn request_channel(
        &self,
        _requests: Flux<Result<Payload, anyhow::Error>>,
    ) -> Flux<Result<Payload, anyhow::Error>> {
        futures_util::stream::once(async {
            Err(anyhow::anyhow!(
                "Paper Exchange RSocket request-channel is unsupported"
            ))
        })
        .boxed()
    }
}

#[derive(Deserialize, Serialize)]
struct PositionManagementRequest {
    method: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<serde_json::Value>,
}
