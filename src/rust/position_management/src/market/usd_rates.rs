#[derive(Clone, Serialize, Deserialize)]

struct UsdRatesResponse {
    rates: BTreeMap<String, f64>,
    updated_at: u64,
    #[serde(default)]
    updated_at_by_currency: BTreeMap<String, u64>,
    #[serde(default)]
    source_record_id_by_currency: BTreeMap<String, String>,
    #[serde(default = "default_fx_source_system")]
    source_system: String,
    #[serde(default)]
    synthetic: bool,
}

fn with_stablecoin_usd_defaults(mut snapshot: UsdRatesResponse) -> UsdRatesResponse {
    for currency in ["USDT", "USDC"] {
        let has_usable_rate = snapshot
            .rates
            .get(currency)
            .is_some_and(|rate| rate.is_finite() && *rate > 0.0);
        if !has_usable_rate {
            snapshot.rates.insert(currency.to_owned(), 1.0);
            snapshot.updated_at_by_currency.remove(currency);
            snapshot.source_record_id_by_currency.remove(currency);
        }
    }
    snapshot.rates.insert("USD".to_owned(), 1.0);
    snapshot
}

fn stablecoin_usd_fallback_snapshot() -> UsdRatesResponse {
    UsdRatesResponse {
        rates: BTreeMap::from([
            ("USD".to_owned(), 1.0),
            ("USDT".to_owned(), 1.0),
            ("USDC".to_owned(), 1.0),
        ]),
        updated_at: 0,
        updated_at_by_currency: BTreeMap::from([("USD".to_owned(), 0)]),
        source_record_id_by_currency: BTreeMap::new(),
        source_system: "stablecoin-parity-default".to_owned(),
        synthetic: true,
    }
}

fn latest_ui_usd_rates() -> UsdRatesResponse {
    latest_stream_usd_rates()
        .map(with_stablecoin_usd_defaults)
        .unwrap_or_else(stablecoin_usd_fallback_snapshot)
}

fn default_fx_source_system() -> String {
    "OKX".to_owned()
}

fn latest_stream_usd_rates() -> Option<UsdRatesResponse> {
    let snapshot = USD_RATE_STREAM_CACHE
        .get_or_init(|| StdRwLock::new(None))
        .read()
        .ok()?
        .clone()?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    let max_age_ms = USD_RATE_STREAM_MAX_AGE.as_millis() as u64;
    let mut rates = BTreeMap::from([("USD".to_owned(), 1.0)]);
    let mut updated_at_by_currency = BTreeMap::from([("USD".to_owned(), 0)]);
    let mut source_record_id_by_currency = BTreeMap::new();
    let mut updated_at = 0;
    for (currency, rate) in snapshot.rates {
        if currency == "USD" {
            continue;
        }
        let timestamp = snapshot
            .updated_at_by_currency
            .get(&currency)
            .copied()
            .unwrap_or(snapshot.updated_at);
        if !rate.is_finite()
            || rate <= 0.0
            || timestamp == 0
            || now_ms.saturating_sub(timestamp) > max_age_ms
        {
            continue;
        }
        rates.insert(currency.clone(), rate);
        updated_at_by_currency.insert(currency.clone(), timestamp);
        if let Some(source_record_id) = snapshot.source_record_id_by_currency.get(&currency) {
            source_record_id_by_currency.insert(currency, source_record_id.clone());
        }
        updated_at = updated_at.max(timestamp);
    }
    (rates.len() > 1).then_some(UsdRatesResponse {
        rates,
        updated_at,
        updated_at_by_currency,
        source_record_id_by_currency,
        source_system: "OKX".to_owned(),
        synthetic: false,
    })
}

fn merge_usd_rate_snapshots(
    fresh: &UsdRatesResponse,
    fallback: &UsdRatesResponse,
) -> UsdRatesResponse {
    let mut merged = fallback.clone();
    merged.rates.extend(fresh.rates.clone());
    merged
        .updated_at_by_currency
        .extend(fresh.updated_at_by_currency.clone());
    merged
        .source_record_id_by_currency
        .extend(fresh.source_record_id_by_currency.clone());
    merged.updated_at = merged.updated_at.max(fresh.updated_at);
    merged.source_system = fresh.source_system.clone();
    merged.synthetic = fresh.synthetic;
    merged.rates.insert("USD".to_owned(), 1.0);
    merged
}

fn cached_usd_rates_with_stream(
    stream: Option<&UsdRatesResponse>,
    cached: &UsdRatesResponse,
) -> UsdRatesResponse {
    stream.map_or_else(
        || cached.clone(),
        |fresh| merge_usd_rate_snapshots(fresh, cached),
    )
}

fn paper_exchange_fx_evidence_events(
    snapshot: &UsdRatesResponse,
    now_ms: u64,
    required_currencies: &BTreeSet<String>,
) -> Vec<serde_json::Value> {
    snapshot
        .rates
        .iter()
        .filter_map(|(currency, rate)| {
            if currency == "USD"
                || !required_currencies.contains(currency)
                || !rate.is_finite()
                || *rate <= 0.0
            {
                return None;
            }
            let timestamp = snapshot
                .updated_at_by_currency
                .get(currency)
                .copied()
                .unwrap_or(snapshot.updated_at);
            let source_record_id = snapshot.source_record_id_by_currency.get(currency)?;
            if timestamp == 0
                || timestamp > now_ms
                || now_ms.saturating_sub(timestamp) > USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                || source_record_id != &format!("{currency}-USD:{timestamp}")
            {
                return None;
            }
            Some(serde_json::json!({
                "schema_version": "paper_exchange_financial_evidence:v1",
                "event_id": format!("okx-usd-fx:{source_record_id}"),
                "source_system": snapshot.source_system,
                "synthetic": snapshot.synthetic,
                "source_epoch": "okx-index-tickers:v1",
                "source_cursor": timestamp,
                "source_record_id": source_record_id,
                "source_timestamp_utc_ms": timestamp,
                "event_type": "fx_mark",
                "portfolio_id": "paper-default",
                "currency": currency,
                "rate_usd": rate,
            }))
        })
        .collect()
}

fn refresh_order_usd_rate_snapshot() {
    let cache = USD_RATE_CACHE.get_or_init(|| Mutex::new(None));
    let Ok(cached_guard) = cache.try_lock() else {
        return;
    };
    let cached = cached_guard.as_ref().map(|(_, rates)| rates.clone());
    let stream = latest_stream_usd_rates();
    let merged = match (stream, cached) {
        (Some(stream), Some(cached)) => Some(merge_usd_rate_snapshots(&stream, &cached)),
        (Some(stream), None) => Some(stream),
        (None, Some(cached)) => Some(cached),
        (None, None) => None,
    };
    USD_RATE_ORDER_SNAPSHOT
        .get_or_init(ArcSwapOption::empty)
        .store(merged.map(Arc::new));
}

async fn get_usd_rates() -> Result<Json<UsdRatesResponse>, (StatusCode, String)> {
    let stream_rates = latest_stream_usd_rates();
    let cache = USD_RATE_CACHE.get_or_init(|| Mutex::new(None));
    let cached_rates = {
        let cached = cache.lock().await;
        cached
            .as_ref()
            .map(|(created, rates)| (created.elapsed(), rates.clone()))
    };
    if let Some((age, rates)) = cached_rates {
        if age >= USD_RATE_CACHE_TTL && !USD_RATE_REFRESHING.swap(true, Ordering::AcqRel) {
            // Keep the order path independent of remote OKX latency. A background
            // refresh updates the last usable snapshot for the next request.
            tokio::spawn(async move {
                if let Ok(rates) = fetch_usd_rates().await {
                    let cache = USD_RATE_CACHE.get_or_init(|| Mutex::new(None));
                    *cache.lock().await = Some((Instant::now(), rates));
                    refresh_order_usd_rate_snapshot();
                }
                USD_RATE_REFRESHING.store(false, Ordering::Release);
            });
        }
        refresh_order_usd_rate_snapshot();
        return Ok(Json(with_stablecoin_usd_defaults(
            cached_usd_rates_with_stream(stream_rates.as_ref(), &rates),
        )));
    }
    if let Some(stream) = stream_rates {
        // A live stream can be fresh for only a subset of quote currencies.
        // Seed the full REST cache once, then let fresh streamed rates override it.
        match fetch_usd_rates().await {
            Ok(fallback) => {
                *cache.lock().await = Some((Instant::now(), fallback.clone()));
                refresh_order_usd_rate_snapshot();
                return Ok(Json(with_stablecoin_usd_defaults(
                    merge_usd_rate_snapshots(&stream, &fallback),
                )));
            }
            Err(_) => return Ok(Json(with_stablecoin_usd_defaults(stream))),
        }
    }
    let rates = match fetch_usd_rates().await {
        Ok(rates) => rates,
        Err(_) => return Ok(Json(stablecoin_usd_fallback_snapshot())),
    };
    *cache.lock().await = Some((Instant::now(), rates.clone()));
    refresh_order_usd_rate_snapshot();
    Ok(Json(with_stablecoin_usd_defaults(rates)))
}

// Order submission must never wait for an external rate request. The background
// refresh loop owns cache population; requests may use the last cached snapshot.
async fn cached_usd_rates_for_order() -> Result<Arc<UsdRatesResponse>, (StatusCode, String)> {
    USD_RATE_ORDER_SNAPSHOT
        .get_or_init(ArcSwapOption::empty)
        .load_full()
        .ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            "USD conversion rates are not warmed yet".to_owned(),
        ))
}

/// Seed the paper-order capacity cache for deterministic integration fixtures.
/// This is available only when the crate's `test-support` feature is enabled.
#[cfg(feature = "test-support")]
pub fn set_test_usd_rates(rates: BTreeMap<String, f64>) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let updated_at_by_currency = rates
        .keys()
        .map(|currency| (currency.clone(), now_ms))
        .collect();
    let source_record_id_by_currency = rates
        .keys()
        .filter(|currency| currency.as_str() != "USD")
        .map(|currency| (currency.clone(), format!("{currency}-USD:{now_ms}")))
        .collect();
    USD_RATE_ORDER_SNAPSHOT
        .get_or_init(ArcSwapOption::empty)
        .store(Some(Arc::new(UsdRatesResponse {
            rates,
            updated_at: now_ms,
            updated_at_by_currency,
            source_record_id_by_currency,
            source_system: "deterministic_test_fixture".to_owned(),
            synthetic: true,
        })));
}

async fn fetch_usd_rates() -> Result<UsdRatesResponse, (StatusCode, String)> {
    let response = HTTP_CLIENT
        .get_or_init(reqwest::Client::new)
        .get("https://www.okx.com/api/v5/market/index-tickers?quoteCcy=USD")
        .send()
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("OKX USD index request failed: {error}"),
            )
        })?
        .error_for_status()
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("OKX USD index request failed: {error}"),
            )
        })?
        .text()
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Could not read OKX USD index response: {error}"),
            )
        })?;
    let response: serde_json::Value = serde_json::from_str(&response).map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("Invalid OKX USD index response: {error}"),
        )
    })?;
    let data = response
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            (
                StatusCode::BAD_GATEWAY,
                "OKX USD index response has no data".to_owned(),
            )
        })?;
    let mut rates = BTreeMap::from([("USD".to_owned(), 1.0)]);
    let mut updated_at_by_currency = BTreeMap::from([("USD".to_owned(), 0)]);
    let mut source_record_id_by_currency = BTreeMap::new();
    let mut updated_at = 0;
    for item in data {
        let Some(instrument) = item.get("instId").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some((currency, quote)) = instrument.split_once('-') else {
            continue;
        };
        if quote != "USD" {
            continue;
        }
        let Some(rate) = item
            .get("idxPx")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<f64>().ok())
        else {
            continue;
        };
        if !rate.is_finite() || rate <= 0.0 {
            continue;
        }
        rates.insert(currency.to_owned(), rate);
        if let Some(timestamp) = item
            .get("ts")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<u64>().ok())
        {
            updated_at_by_currency.insert(currency.to_owned(), timestamp);
            if let Some(instrument) = item.get("instId").and_then(serde_json::Value::as_str) {
                source_record_id_by_currency
                    .insert(currency.to_owned(), format!("{instrument}:{timestamp}"));
            }
            updated_at = updated_at.max(timestamp);
        }
    }
    if rates.len() == 1 {
        return Err((
            StatusCode::BAD_GATEWAY,
            "OKX returned no usable USD index rates".to_owned(),
        ));
    }
    Ok(UsdRatesResponse {
        rates,
        updated_at,
        updated_at_by_currency,
        source_record_id_by_currency,
        source_system: "OKX".to_owned(),
        synthetic: false,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        ArcSwapOption, UsdRatesResponse, cached_usd_rates_with_stream,
        paper_exchange_fx_evidence_events, stablecoin_usd_fallback_snapshot,
        with_stablecoin_usd_defaults,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn rates(
        values: &[(&str, f64)],
        updated_at: u64,
        currency_times: &[(&str, u64)],
    ) -> UsdRatesResponse {
        let updated_at_by_currency = currency_times
            .iter()
            .map(|(currency, timestamp)| ((*currency).to_owned(), *timestamp))
            .collect::<BTreeMap<_, _>>();
        UsdRatesResponse {
            rates: values
                .iter()
                .map(|(currency, rate)| ((*currency).to_owned(), *rate))
                .collect(),
            updated_at,
            source_record_id_by_currency: currency_times
                .iter()
                .map(|(currency, timestamp)| {
                    (
                        (*currency).to_owned(),
                        format!("{currency}-USD:{timestamp}"),
                    )
                })
                .collect(),
            updated_at_by_currency,
            source_system: "OKX".to_owned(),
            synthetic: false,
        }
    }

    #[test]
    fn independent_fx_evidence_keeps_okx_record_identity_and_excludes_stale_or_unattributed_marks()
    {
        let snapshot = rates(
            &[
                ("USD", 1.0),
                ("USDT", 0.999),
                ("BTC", 68_000.0),
                ("EUR", 1.08),
            ],
            200_000,
            &[("USDT", 200_000), ("BTC", 200_000), ("EUR", 1)],
        );
        let mut snapshot = snapshot;
        snapshot.source_record_id_by_currency.remove("BTC");
        let required = BTreeSet::from(["USDT".to_owned(), "BTC".to_owned(), "EUR".to_owned()]);
        let events = paper_exchange_fx_evidence_events(&snapshot, 250_000, &required);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["source_system"], "OKX");
        assert_eq!(events[0]["source_epoch"], "okx-index-tickers:v1");
        assert_eq!(events[0]["source_cursor"], 200_000);
        assert_eq!(events[0]["source_record_id"], "USDT-USD:200000");
        assert_eq!(events[0]["source_timestamp_utc_ms"], 200_000);
        assert_eq!(events[0]["event_type"], "fx_mark");
        assert_eq!(events[0]["rate_usd"], 0.999);
    }

    #[test]
    fn stablecoin_ui_defaults_are_available_without_fabricating_execution_fx_evidence() {
        let market = with_stablecoin_usd_defaults(rates(
            &[("USD", 1.0), ("USDT", 0.999), ("BTC", 68_000.0)],
            200_000,
            &[("USDT", 200_000), ("BTC", 200_000)],
        ));
        assert_eq!(market.rates["USDT"], 0.999);
        assert_eq!(market.rates["USDC"], 1.0);
        assert_eq!(market.updated_at_by_currency.get("USDC"), None);
        assert_eq!(market.source_record_id_by_currency.get("USDC"), None);

        let fallback = stablecoin_usd_fallback_snapshot();
        assert_eq!(fallback.rates["USD"], 1.0);
        assert_eq!(fallback.rates["USDT"], 1.0);
        assert_eq!(fallback.rates["USDC"], 1.0);
        assert!(fallback.synthetic);
        assert!(fallback.source_record_id_by_currency.is_empty());
    }

    #[test]
    #[ignore = "manual microbenchmark; run with cargo test --release usd_rate_order_lookup_benchmark -- --ignored --nocapture"]
    fn usd_rate_order_lookup_benchmark() {
        use std::{hint::black_box, sync::Arc, time::Instant};

        let stream = rates(
            &[("USD", 1.0), ("USDT", 0.999), ("BTC", 68_000.0)],
            200,
            &[("USDT", 200), ("BTC", 200)],
        );
        let cached = rates(
            &[
                ("USD", 1.0),
                ("USDT", 1.0),
                ("BTC", 67_900.0),
                ("EUR", 1.08),
                ("GBP", 1.27),
                ("JPY", 0.0067),
            ],
            150,
            &[
                ("USDT", 150),
                ("BTC", 150),
                ("EUR", 150),
                ("GBP", 150),
                ("JPY", 150),
            ],
        );
        let merged = cached_usd_rates_with_stream(Some(&stream), &cached);
        let snapshot = ArcSwapOption::from(Some(Arc::new(merged)));
        const ITERATIONS: usize = 1_000_000;

        let started = Instant::now();
        for _ in 0..ITERATIONS {
            black_box(cached_usd_rates_with_stream(Some(&stream), &cached));
        }
        let merge_ns = started.elapsed().as_nanos() as f64 / ITERATIONS as f64;

        let started = Instant::now();
        for _ in 0..ITERATIONS {
            black_box(snapshot.load_full());
        }
        let snapshot_ns = started.elapsed().as_nanos() as f64 / ITERATIONS as f64;

        println!(
            "USD rate order lookup: merge+clone={merge_ns:.1} ns/op, premerged snapshot={snapshot_ns:.1} ns/op, speedup={:.1}x",
            merge_ns / snapshot_ns
        );
    }

    #[test]
    fn partial_fresh_stream_keeps_cached_quote_rates_and_overrides_stale_values() {
        let fresh_stream = rates(&[("USD", 1.0), ("USDT", 0.999)], 200, &[("USDT", 200)]);
        let cached = rates(
            &[("USD", 1.0), ("USDT", 1.0), ("EUR", 1.08), ("TRY", 0.03)],
            150,
            &[("USDT", 140), ("EUR", 150), ("TRY", 150)],
        );

        let merged = cached_usd_rates_with_stream(Some(&fresh_stream), &cached);

        assert_eq!(merged.rates["USDT"], 0.999);
        assert_eq!(merged.rates["EUR"], 1.08);
        assert_eq!(merged.rates["TRY"], 0.03);
        assert_eq!(merged.rates["USD"], 1.0);
        assert_eq!(merged.updated_at_by_currency["USDT"], 200);
        assert_eq!(merged.updated_at_by_currency["EUR"], 150);
        assert_eq!(merged.updated_at, 200);
    }
}
