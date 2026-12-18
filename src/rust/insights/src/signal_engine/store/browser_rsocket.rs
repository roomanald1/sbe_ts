use anyhow::{Context, bail};
use futures_util::{Stream, stream};
use rsocket_rust::prelude::*;
use rsocket_rust_transport_websocket::WebsocketServerTransport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::watch;

use super::{
    AutoTraderFunnelDetailQuery, HistoricalAuditReadControl, SignalStore,
    StrategySnapshotHistoryQuery, parse_entry_audit_decision_ids, signal_ui_snapshot,
};

#[derive(Deserialize)]
struct BrowserRequest {
    method: String,
    path: String,
    body: Option<Value>,
}

#[derive(Serialize)]
struct BrowserResponse {
    status: u16,
    body: Value,
}

#[derive(Clone)]
struct InsightsBrowserResponder {
    store: SignalStore,
    news: watch::Receiver<Arc<Value>>,
}

impl InsightsBrowserResponder {
    async fn respond(&self, request: BrowserRequest) -> anyhow::Result<BrowserResponse> {
        let (path, query) = split_path_query(&request.path)?;
        let method = request.method.to_ascii_uppercase();
        let result = match (method.as_str(), path.as_str()) {
            ("GET", "/signals/auto-trader-dashboard") => {
                serde_json::to_value(self.store.auto_trader_dashboard().await?)?
            }
            ("GET", "/signals/auto-trader-decision-quality") => serde_json::to_value(
                self.store
                    .auto_trader_decision_quality(number(&query, "since"))
                    .await?,
            )?,
            ("GET", "/signals/auto-trader-execution-quality") => serde_json::to_value(
                self.store
                    .auto_trader_execution_quality(number(&query, "since"))
                    .await?,
            )?,
            ("GET", "/signals/auto-trader-funnel") => {
                match self.store.load_auto_trader_funnel_snapshot().await {
                    Ok(snapshot) => serde_json::to_value(snapshot)?,
                    Err(error) => {
                        return Ok(BrowserResponse {
                            status: 500,
                            body: serde_json::json!({"error": error.to_string()}),
                        });
                    }
                }
            }
            ("GET", "/signals/auto-trader-funnel-details") => {
                let detail_query = match parse_auto_trader_funnel_detail_query(&query) {
                    Ok(query) => query,
                    Err(error) => {
                        return Ok(BrowserResponse {
                            status: 400,
                            body: serde_json::json!({"error": error.to_string()}),
                        });
                    }
                };
                match self
                    .store
                    .load_auto_trader_funnel_details(detail_query)
                    .await
                {
                    Ok(page) => serde_json::to_value(page)?,
                    Err(error) => {
                        return Ok(BrowserResponse {
                            status: 500,
                            body: serde_json::json!({"error": error.to_string()}),
                        });
                    }
                }
            }
            ("GET", "/signals/auto-trader-execution-audit") => {
                if let Some(decision_ids) = query.get("decision_ids") {
                    let decision_ids = match parse_entry_audit_decision_ids(decision_ids) {
                        Ok(decision_ids) => decision_ids,
                        Err(error) => {
                            return Ok(BrowserResponse {
                                status: 400,
                                body: serde_json::json!({"error": error.to_string()}),
                            });
                        }
                    };
                    serde_json::json!({
                        "items": self.store.load_auto_trader_entry_audits(
                            decision_ids,
                        ).await?
                    })
                } else {
                    serde_json::to_value(
                        self.store
                            .load_auto_trader_execution_audit_page(
                                signed_number(&query, "cursor"),
                                number(&query, "since"),
                                usize_number(&query, "limit").unwrap_or(500),
                            )
                            .await?,
                    )?
                }
            }
            ("GET", "/signals/auto-trader-audit") => serde_json::to_value(
                self.store
                    .load_auto_trader_audit_page(
                        number(&query, "since"),
                        signed_number(&query, "cursor"),
                        usize_number(&query, "limit").unwrap_or(10_000),
                        query.get("stage").cloned(),
                    )
                    .await?,
            )?,
            ("POST", "/signals/auto-trader-audit") => {
                self.store
                    .save_auto_trader_audit(request.body.context("audit request body is required")?)
                    .await?;
                return Ok(BrowserResponse {
                    status: 204,
                    body: Value::Null,
                });
            }
            ("POST", "/signals/auto-trader-audit/batch") => {
                let events = request
                    .body
                    .context("audit batch request body is required")?
                    .as_array()
                    .context("audit batch body must be an array")?
                    .clone();
                self.store.save_auto_trader_audit_batch(events).await?;
                return Ok(BrowserResponse {
                    status: 204,
                    body: Value::Null,
                });
            }
            ("GET", "/signals/book-snapshots") => serde_json::to_value(
                self.store
                    .book_snapshots(
                        number(&query, "since"),
                        usize_number(&query, "limit")
                            .unwrap_or(10_000)
                            .clamp(1, 50_000),
                    )
                    .await?,
            )?,
            ("GET", "/signals/research-features") => serde_json::to_value(
                self.store
                    .research_features(
                        number(&query, "since"),
                        usize_number(&query, "limit")
                            .unwrap_or(10_000)
                            .clamp(1, 50_000),
                    )
                    .await?,
            )?,
            ("GET", "/signals/external-market") => serde_json::to_value(
                self.store
                    .external_market_features(
                        number(&query, "since"),
                        usize_number(&query, "limit")
                            .unwrap_or(10_000)
                            .clamp(1, 50_000),
                    )
                    .await?,
            )?,
            ("GET", "/internal/strategy-snapshot-history") => {
                let query = StrategySnapshotHistoryQuery {
                    symbol: query.get("symbol").cloned().unwrap_or_default(),
                    from_ms: number(&query, "fromMs").unwrap_or_default(),
                    through_ms: number(&query, "throughMs").unwrap_or_default(),
                    cursor: query.get("cursor").cloned(),
                    limit: usize_number(&query, "limit"),
                    newest_first: query
                        .get("newestFirst")
                        .is_some_and(|value| value == "true"),
                };
                serde_json::to_value(self.store.strategy_snapshot_history(query).await?)?
            }
            ("GET", "/internal/diagnostics/historical-audit-reads") => {
                self.store.historical_audit_reads.snapshot()
            }
            _ => bail!("unsupported Insights browser request: {method} {path}"),
        };
        Ok(BrowserResponse {
            status: 200,
            body: result,
        })
    }
}

fn news_snapshot_stream(
    news: watch::Receiver<Arc<Value>>,
) -> impl Stream<Item = anyhow::Result<Payload>> + Send + 'static {
    stream::unfold((news, true), |(mut news, initial)| async move {
        if !initial && news.changed().await.is_err() {
            return None;
        }
        let snapshot = news.borrow_and_update().clone();
        let payload = Payload::builder()
            .set_data(serde_json::to_vec(snapshot.as_ref()).unwrap_or_default())
            .build();
        Some((Ok(payload), (news, false)))
    })
}

#[rsocket_rust::async_trait]
impl RSocket for InsightsBrowserResponder {
    async fn metadata_push(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Insights browser endpoint accepts request-response and request-stream")
    }

    async fn fire_and_forget(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Insights browser mutations require a response")
    }

    async fn request_response(&self, req: Payload) -> anyhow::Result<Option<Payload>> {
        let data = req.data().context("Insights browser request is empty")?;
        let request: BrowserRequest =
            serde_json::from_slice(data).context("invalid Insights browser request")?;
        let method = request.method.clone();
        let path = request
            .path
            .split('?')
            .next()
            .unwrap_or(&request.path)
            .to_owned();
        let response = match self.respond(request).await {
            Ok(response) => response,
            Err(error) => {
                eprintln!(
                    "Insights browser RSocket request failed: method={method} path={path} error={error:#}"
                );
                return Err(error);
            }
        };
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        req: Payload,
    ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        let route = req
            .data()
            .and_then(|data| serde_json::from_slice::<Value>(data).ok())
            .and_then(|value| {
                value
                    .get("route")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        if route.as_deref() == Some("news.snapshot") {
            return Box::pin(news_snapshot_stream(self.news.clone()));
        }
        if route.as_deref() != Some("ui.snapshot") {
            return Box::pin(stream::once(async {
                Err(anyhow::anyhow!("unsupported Insights browser stream"))
            }));
        }
        let store = self.store.clone();
        Box::pin(stream::unfold(
            (store, tokio::time::interval(Duration::from_secs(15)), true),
            |(store, mut interval, initial)| async move {
                if !initial {
                    interval.tick().await;
                }
                let state = signal_ui_snapshot(&store).await;
                let message = serde_json::json!({"type":"snapshot","state":state});
                let payload = Payload::builder()
                    .set_data(serde_json::to_vec(&message).unwrap_or_default())
                    .build();
                Some((Ok(payload), (store, interval, false)))
            },
        ))
    }

    fn request_channel(
        &self,
        _requests: Flux<anyhow::Result<Payload>>,
    ) -> Flux<anyhow::Result<Payload>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!(
                "Insights browser request-channel is unsupported"
            ))
        }))
    }
}

#[cfg(test)]
mod news_snapshot_stream_tests {
    use super::news_snapshot_stream;
    use futures_util::StreamExt;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::watch;

    #[tokio::test]
    async fn emits_current_snapshot_then_each_changed_snapshot() {
        let initial = Arc::new(json!({"updated_at_ms": 1, "articles": []}));
        let (sender, receiver) = watch::channel(initial);
        let mut stream = Box::pin(news_snapshot_stream(receiver));
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(first.data().unwrap()).unwrap()["updated_at_ms"],
            1
        );

        sender.send_replace(Arc::new(json!({"updated_at_ms": 2, "articles": []})));
        let second = stream.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(second.data().unwrap()).unwrap()["updated_at_ms"],
            2
        );
    }
}

pub async fn serve_insights_browser_rsocket(
    store: SignalStore,
    news: watch::Receiver<Arc<Value>>,
) -> anyhow::Result<()> {
    let port =
        std::env::var("INSIGHTS_BROWSER_RSOCKET_PORT").unwrap_or_else(|_| "10011".to_owned());
    let address = format!("0.0.0.0:{port}");
    eprintln!("Insights browser RSocket listening on ws://{address}");
    let responder = InsightsBrowserResponder { store, news };
    RSocketFactory::receive()
        .transport(WebsocketServerTransport::from(address))
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(responder.clone()))
        }))
        .serve()
        .await?;
    Ok(())
}

fn split_path_query(path: &str) -> anyhow::Result<(String, HashMap<String, String>)> {
    let uri = path
        .parse::<axum::http::Uri>()
        .context("invalid request path")?;
    let mut query = HashMap::new();
    if let Some(raw) = uri.query() {
        for part in raw.split('&').filter(|part| !part.is_empty()) {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            query.insert(decode_query_component(key)?, decode_query_component(value)?);
        }
    }
    Ok((uri.path().to_owned(), query))
}

fn decode_query_component(value: &str) -> anyhow::Result<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                let (Some(high), Some(low)) = (high, low) else {
                    bail!("invalid percent-encoding in query string");
                };
                decoded.push(((high << 4) | low) as u8);
                index += 2;
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    Ok(String::from_utf8(decoded).context("query string is not UTF-8")?)
}

fn number(query: &HashMap<String, String>, key: &str) -> Option<u64> {
    query.get(key)?.parse().ok()
}

fn signed_number(query: &HashMap<String, String>, key: &str) -> Option<i64> {
    query.get(key)?.parse().ok()
}

fn usize_number(query: &HashMap<String, String>, key: &str) -> Option<usize> {
    query.get(key)?.parse().ok()
}

fn parse_auto_trader_funnel_detail_query(
    query: &HashMap<String, String>,
) -> anyhow::Result<AutoTraderFunnelDetailQuery> {
    let allowed = [
        "window",
        "stage_family",
        "symbol",
        "strategy",
        "reason_code",
        "symbol_unavailable",
        "strategy_unavailable",
        "before_timestamp_ms",
        "before_decision_id",
        "before_stage",
        "limit",
    ];
    if query.keys().any(|key| !allowed.contains(&key.as_str())) {
        bail!("unknown AutoTrader funnel detail query parameter");
    }
    let window = query
        .get("window")
        .context("AutoTrader funnel detail requires window")?
        .clone();
    if !["1h", "24h", "7d"].contains(&window.as_str()) {
        bail!("unsupported AutoTrader funnel window");
    }
    let parse_bool = |key: &str| -> anyhow::Result<Option<bool>> {
        query
            .get(key)
            .map(|value| match value.as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => bail!("invalid boolean for {key}"),
            })
            .transpose()
    };
    let before_timestamp_ms = query
        .get("before_timestamp_ms")
        .map(|value| value.parse::<u64>().context("invalid before_timestamp_ms"))
        .transpose()?;
    let limit = query
        .get("limit")
        .map(|value| {
            value
                .parse::<usize>()
                .context("invalid funnel detail limit")
        })
        .transpose()?;
    let result = AutoTraderFunnelDetailQuery {
        window,
        stage_family: query.get("stage_family").cloned(),
        symbol: query.get("symbol").cloned(),
        symbol_unavailable: parse_bool("symbol_unavailable")?,
        strategy: query.get("strategy").cloned(),
        strategy_unavailable: parse_bool("strategy_unavailable")?,
        reason_code: query.get("reason_code").cloned(),
        before_timestamp_ms,
        before_decision_id: query.get("before_decision_id").cloned(),
        before_stage: query.get("before_stage").cloned(),
        limit,
    };
    super::validate_auto_trader_funnel_detail_query(&result)?;
    Ok(result)
}

#[cfg(test)]
mod auto_trader_funnel_browser_tests {
    use super::*;
    use std::path::PathBuf;

    fn test_responder() -> (InsightsBrowserResponder, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "insights-funnel-rsocket-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        drop(connection);
        let (writer, _writer_rx) = tokio::sync::mpsc::channel(1);
        let (audit_writer, _audit_writer_rx) = tokio::sync::mpsc::channel(1);
        let store = SignalStore {
            path: path.clone(),
            audit_path: path.clone(),
            writer,
            audit_writer: audit_writer.into(),
            best_cache: Arc::new(tokio::sync::Mutex::new(None)),
            execution_quality_cache: Arc::new(tokio::sync::Mutex::new(None)),
            decision_quality_cache: Arc::new(tokio::sync::Mutex::new(None)),
            calibration_records_cache: Arc::new(tokio::sync::Mutex::new(None)),
            historical_audit_reads: Arc::new(HistoricalAuditReadControl::default()),
            ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        };
        let (_, news) = watch::channel(Arc::new(Value::Null));
        (InsightsBrowserResponder { store, news }, path)
    }

    #[tokio::test]
    async fn funnel_browser_gets_serialize_snapshot_and_paged_detail_responses() {
        let (responder, path) = test_responder();
        let snapshot = responder
            .respond(BrowserRequest {
                method: "GET".into(),
                path: "/signals/auto-trader-funnel".into(),
                body: None,
            })
            .await
            .unwrap();
        assert_eq!(snapshot.status, 200);
        assert_eq!(snapshot.body["windows"].as_array().unwrap().len(), 3);
        assert_eq!(snapshot.body["upstreamCompleteness"], "unknown");

        let details = responder
            .respond(BrowserRequest {
                method: "GET".into(),
                path: "/signals/auto-trader-funnel-details?window=24h&stage_family=strategy_rejection&symbol_unavailable=true&limit=100".into(),
                body: None,
            })
            .await
            .unwrap();
        assert_eq!(details.status, 200);
        assert_eq!(details.body["window"], "24h");
        assert_eq!(details.body["returnedCount"], 0);
        assert_eq!(details.body["truncated"], false);

        let metrics = responder
            .respond(BrowserRequest {
                method: "GET".into(),
                path: "/internal/diagnostics/historical-audit-reads".into(),
                body: None,
            })
            .await
            .unwrap();
        assert_eq!(metrics.status, 200);
        assert_eq!(metrics.body["concurrency_limit"], 2);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn funnel_browser_rejects_invalid_filters_and_non_get_methods() {
        let (responder, path) = test_responder();
        for path_query in [
            "/signals/auto-trader-funnel-details?window=24h&stage_family=unknown",
            "/signals/auto-trader-funnel-details?window=24h&before_timestamp_ms=12",
            "/signals/auto-trader-funnel-details?window=24h&symbol_unavailable=yes",
            "/signals/auto-trader-funnel-details?window=24h&unexpected=x",
        ] {
            let response = responder
                .respond(BrowserRequest {
                    method: "GET".into(),
                    path: path_query.into(),
                    body: None,
                })
                .await
                .unwrap();
            assert_eq!(response.status, 400, "{path_query}");
        }
        let post = responder
            .respond(BrowserRequest {
                method: "POST".into(),
                path: "/signals/auto-trader-funnel".into(),
                body: Some(serde_json::json!({})),
            })
            .await;
        assert!(post.is_err());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_query_component, split_path_query};

    #[test]
    fn parses_and_decodes_browser_query_parameters() {
        let (path, query) =
            split_path_query("/signals/auto-trader-audit?stage=strategy%3Aevaluation&limit=1000")
                .unwrap();
        assert_eq!(path, "/signals/auto-trader-audit");
        assert_eq!(
            query.get("stage").map(String::as_str),
            Some("strategy:evaluation")
        );
        assert_eq!(query.get("limit").map(String::as_str), Some("1000"));
        assert_eq!(decode_query_component("a+b").unwrap(), "a b");
    }

    #[test]
    fn rejects_malformed_query_encoding() {
        assert!(decode_query_component("%XZ").is_err());
        assert!(decode_query_component("%E0%A4").is_err());
    }
}
