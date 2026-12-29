struct ServerResponder {
    daily_candle_service: Arc<crate::binance_daily_candles::DailyCandleService>,
    price_updates: tokio::sync::broadcast::Sender<Bytes>,
    instrument_lookup: Arc<HashSet<Arc<str>>>,
    signal_events: broadcast::Sender<Bytes>,
    usd_rate_snapshot: watch::Sender<Bytes>,
}

impl RSocket for ServerResponder {
    fn request_stream(
        &self,
        payload: Payload,
    ) -> Pin<
        Box<
            dyn Stream<Item = Result<rsocket_rust::prelude::Payload, anyhow::Error>>
                + Send
                + 'static,
        >,
    > {
        if payload
            .data()
            .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
            == Some("tickers:*")
        {
            let stream = futures_util::stream::unfold(
                self.price_updates.subscribe(),
                |mut updates| async move {
                    loop {
                        match updates.recv().await {
                            Ok(data) => {
                                crate::metrics::record_queue_depth("ticker_batches", updates.len());
                                break Some((Ok(Payload::new(Some(data), None)), updates));
                            }
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                crate::metrics::record_queue_lagged("ticker_batches", skipped);
                                crate::service_log!(
                                    "WARN",
                                    "RSocket ticker subscriber lagged; skipped {skipped} updates"
                                );
                                continue;
                            }
                            Err(broadcast::error::RecvError::Closed) => break None,
                        }
                    }
                },
            )
            .boxed();
            return log_stream_end(
                stream,
                "FeedHandlers ticker API client disconnected".to_owned(),
            );
        }

        if payload
            .data()
            .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
            == Some("usd-rates:*")
        {
            let stream = futures_util::stream::unfold(
                (self.usd_rate_snapshot.subscribe(), true),
                |(mut snapshot, initial)| async move {
                    if !initial && snapshot.changed().await.is_err() {
                        return None;
                    }
                    let data = snapshot.borrow_and_update().clone();
                    Some((Ok(Payload::new(Some(data), None)), (snapshot, false)))
                },
            )
            .boxed();
            return log_stream_end(
                stream,
                "FeedHandlers USD rate stream disconnected".to_owned(),
            );
        }

        if payload
            .data()
            .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
            == Some("signal-events:*")
        {
            let stream = futures_util::stream::unfold(
                self.signal_events.subscribe(),
                |mut events| async move {
                    loop {
                        match events.recv().await {
                            Ok(data) => {
                                crate::metrics::record_queue_depth("signal_events", events.len());
                                break Some((Ok(Payload::new(Some(data), None)), events));
                            },
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                crate::metrics::record_queue_lagged("signal_events", skipped);
                                crate::service_log!("WARN", "Insights signal-event subscriber lagged; skipped {skipped} events");
                                continue;
                            }
                            Err(broadcast::error::RecvError::Closed) => break None,
                        }
                    }
                },
            ).boxed();
            return log_stream_end(
                stream,
                "Insights signal-event stream disconnected".to_owned(),
            );
        }

        if payload
            .data()
            .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
            .is_some_and(|request| request.starts_with("dated-book:"))
        {
            let Some((contract, expiry_ms)) = requested_dated_contract(&payload) else {
                return Box::pin(futures_util::stream::once(async {
                    Err(anyhow::anyhow!(
                        "invalid exact dated USD-M contract or expiry"
                    ))
                }));
            };
            return match dated_book_request_stream(contract, expiry_ms) {
                Ok(stream) => log_stream_end(
                    stream,
                    format!("RSocket client disconnected from dated USD-M book {contract}"),
                ),
                Err(error) => Box::pin(futures_util::stream::once(async move { Err(error) })),
            };
        }

        if let Some(instrument) = requested_book_instrument(&payload) {
            if !instrument.is_ascii() || instrument.is_empty() || instrument.len() > SYMBOL_LENGTH {
                return Box::pin(futures_util::stream::once(async {
                    Err(anyhow::anyhow!("invalid OKX book instrument request"))
                }));
            }
            let Some(instrument) = self.instrument_lookup.get(instrument) else {
                let instrument = instrument.to_owned();
                return Box::pin(futures_util::stream::once(async move {
                    Err(anyhow::anyhow!(
                        "instrument is not available in the current OKX subscription: {instrument}"
                    ))
                }));
            };
            crate::service_log!("INFO", "Subscribing to OKX books for {instrument}");
            return log_stream_end(
                book_request_stream(instrument.to_string()),
                format!(
                    "RSocket UI disconnected or cancelled the OKX book stream for {instrument}"
                ),
            );
        }

        crate::service_log!("INFO", "RSocket request stream source: OKX");
        let stream = futures_util::stream::unfold(
            self.price_updates.subscribe(),
            |mut updates| async move {
                loop {
                    match updates.recv().await {
                        Ok(data) => {
                            crate::metrics::record_queue_depth("price_updates", updates.len());
                            break Some((Ok(Payload::new(Some(data), None)), updates));
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            crate::metrics::record_queue_lagged("price_updates", skipped);
                            crate::service_log!(
                                "ERROR",
                                "RSocket price stream recovered after skipping {skipped} updates"
                            );
                        }
                        Err(broadcast::error::RecvError::Closed) => break None,
                    }
                }
            },
        )
        .boxed();

        log_stream_end(
            stream,
            "RSocket UI disconnected or cancelled the market price stream".to_owned(),
        )
    }

    #[doc = " Metadata-Push interaction model of RSocket."]
    #[allow(
        elided_named_lifetimes,
        clippy::type_complexity,
        clippy::type_repetition_in_bounds
    )]
    fn metadata_push<'life0, 'async_trait>(
        &'life0 self,
        _req: Payload,
    ) -> ::core::pin::Pin<
        Box<dyn ::core::future::Future<Output = Result<()>> + ::core::marker::Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket metadata push is unsupported")) })
    }

    #[doc = " Fire and Forget interaction model of RSocket."]
    #[allow(
        elided_named_lifetimes,
        clippy::type_complexity,
        clippy::type_repetition_in_bounds
    )]
    fn fire_and_forget<'life0, 'async_trait>(
        &'life0 self,
        _req: Payload,
    ) -> ::core::pin::Pin<
        Box<dyn ::core::future::Future<Output = Result<()>> + ::core::marker::Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket fire-and-forget is unsupported")) })
    }

    #[doc = " Request-Response interaction model of RSocket."]
    #[allow(
        elided_named_lifetimes,
        clippy::type_complexity,
        clippy::type_repetition_in_bounds
    )]
    fn request_response<'life0, 'async_trait>(
        &'life0 self,
        req: Payload,
    ) -> ::core::pin::Pin<
        Box<
            dyn ::core::future::Future<Output = Result<Option<Payload>>>
                + ::core::marker::Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            if let Some(data) = req.data() {
                if let Ok(strategy::ScoutCoordinatorRequest::WorkerRoute(command)) =
                    serde_json::from_slice::<strategy::ScoutCoordinatorRequest>(data)
                {
                    if command.method != strategy::ScoutWorkerHttpMethod::Post {
                        anyhow::bail!("unsupported FeedHandlers RSocket route: {}", command.path);
                    }
                    let (status, body) = match command.path.as_str() {
                        "/internal/market/candles" => {
                            let request: crate::binance_daily_candles::DailyCandleRequest =
                                serde_json::from_value(command.payload)?;
                            let response = self.daily_candle_service.daily_candles(request).await?;
                            (200, serde_json::to_value(response)?)
                        }
                        _ => anyhow::bail!(
                            "unsupported FeedHandlers RSocket route: {}",
                            command.path
                        ),
                    };
                    let result = strategy::ScoutCoordinatorResponse::WorkerRoute(
                        strategy::ScoutCoordinatorRouteResult {
                            request_id: command.request_id,
                            status,
                            body,
                        },
                    );
                    return Ok(Some(
                        Payload::builder()
                            .set_data(serde_json::to_vec(&result)?)
                            .build(),
                    ));
                }
            }
            let route = req
                .data()
                .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
                .ok_or_else(|| anyhow::anyhow!("invalid FeedHandlers request-response route"))?;
            let Some(instrument_type) =
                crate::okx::connectivity::OkxInstrumentType::parse_route(route)
            else {
                anyhow::bail!("unsupported FeedHandlers request-response route: {route}");
            };
            let instrument_filters =
                crate::okx::connectivity::get_instrument_filters(instrument_type)
                    .await
                    .map_err(|error| {
                        anyhow::anyhow!(
                            "authoritative OKX {instrument_type:?} instrument filter retrieval failed: {error:#}"
                        )
                    })?;
            let observed_at_utc_ms: u64 = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| anyhow::anyhow!("system clock is before Unix epoch: {error}"))?
                .as_millis()
                .try_into()
                .map_err(|_| anyhow::anyhow!("instrument filter timestamp overflow"))?;
            let valid_until_utc_ms = observed_at_utc_ms
                .checked_add(30_000)
                .ok_or_else(|| anyhow::anyhow!("instrument filter expiry overflow"))?;
            let symbols = if instrument_type == crate::okx::connectivity::OkxInstrumentType::Spot {
                match get_all_spot_instruments().await {
                    Ok(symbols) => symbols,
                    Err(error) => {
                        crate::service_log!(
                            "ERROR",
                            "Unable to load full spot instrument list: {error:#}; using ticker symbols"
                        );
                        get_instrument_data().await.unwrap_or_default()
                    }
                }
            } else {
                instrument_filters
                    .iter()
                    .filter(|instrument| instrument.status == "live")
                    .map(|instrument| instrument.symbol.clone())
                    .collect()
            };
            let source_id = format!("okx-public-instruments-v1:{}", instrument_type.as_okx_parameter());
            let data = serde_json::to_vec(&serde_json::json!({
                "schema_version": "okx_instrument_filters:v1",
                "source_id": source_id,
                "instrument_type": instrument_type.as_okx_parameter(),
                "observed_at_utc_ms": observed_at_utc_ms,
                "valid_until_utc_ms": valid_until_utc_ms,
                "symbols": symbols,
                "instruments": instrument_filters
            }))?;
            Ok(Some(Payload::new(Some(Bytes::from(data)), None)))
        })
    }

    #[doc = " Request-Channel interaction model of RSocket."]
    fn request_channel(&self, _reqs: Flux<Result<Payload>>) -> Flux<Result<Payload>> {
        futures_util::stream::once(async {
            Err(anyhow::anyhow!("RSocket request-channel is unsupported"))
        })
        .boxed()
    }
}

fn is_instrument_list_request(payload: &Payload) -> bool {
    payload
        .data()
        .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
        .is_some_and(|route| {
            crate::okx::connectivity::OkxInstrumentType::parse_route(route).is_some()
        })
}

#[cfg(test)]
mod daily_candle_route_tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use tokio::net::TcpListener;

    async fn mock_klines() -> Json<Vec<Vec<serde_json::Value>>> {
        let row = serde_json::json!([0, "1", "3", "0.5", "2", "10", 1, "20", 5, "4", "8", "0"])
            .as_array()
            .unwrap()
            .clone();
        Json(vec![row])
    }

    #[tokio::test]
    async fn rsocket_dispatches_daily_candle_requests_and_returns_typed_candles() {
        let upstream = Router::new().route("/api/v3/klines", get(mock_klines));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let upstream_server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let (price_updates, _) = broadcast::channel(1);
        let (signal_events, _) = broadcast::channel(1);
        let (usd_rate_snapshot, _) = watch::channel(Bytes::new());
        let responder = ServerResponder {
            daily_candle_service: Arc::new(
                crate::binance_daily_candles::DailyCandleService::new(format!(
                    "http://{address}/api/v3/klines"
                ))
                .unwrap(),
            ),
            price_updates,
            instrument_lookup: Arc::new(HashSet::new()),
            signal_events,
            usd_rate_snapshot,
        };
        let command = strategy::ScoutCoordinatorRouteCommand {
            request_id: "daily-candle-invalid-interval".into(),
            strategy: None,
            method: strategy::ScoutWorkerHttpMethod::Post,
            path: "/internal/market/candles".into(),
            payload: serde_json::json!({
                "symbols": ["BTCUSDT"],
                "interval": "1d",
                "limit": 260
            }),
        };
        let request = Payload::builder()
            .set_data(
                serde_json::to_vec(&strategy::ScoutCoordinatorRequest::WorkerRoute(command))
                    .unwrap(),
            )
            .build();
        let response = responder.request_response(request).await.unwrap().unwrap();
        let response: strategy::ScoutCoordinatorResponse =
            serde_json::from_slice(response.data().unwrap()).unwrap();
        let strategy::ScoutCoordinatorResponse::WorkerRoute(result) = response else {
            panic!("FeedHandlers returned an unexpected RSocket response");
        };
        assert_eq!(result.status, 200);
        assert_eq!(result.body["schema_version"], 1);
        assert_eq!(result.body["source"], "binance_spot_rest");
        assert_eq!(result.body["candles"]["BTCUSDT"][0]["high"], 3.0);
        upstream_server.abort();
    }
}
