async fn load_signal_market_snapshot(
    state: &AutoTraderState,
    dashboard: &Dashboard,
    now: u64,
    signal: &Signal,
    require_source_identity: bool,
) -> Result<SignalMarketSnapshot, CycleResult> {
    let cache_lookup_started = Instant::now();
    let cached_market = dashboard.markets.get(&signal.symbol).cloned();
    let market_cache_lookup_ms = cache_lookup_started.elapsed().as_secs_f64() * 1_000.0;
    let fetch_started = Instant::now();
    let (market, fetched) = select_signal_market_book(
        cached_market,
        now.saturating_mul(1000),
        signal.symbol.clone(),
        require_source_identity,
        |symbol| async move { fresh_subscribed_market_book(state, &symbol).await },
    )
    .await;
    let market_http_fetch_ms = if fetched {
        fetch_started.elapsed().as_secs_f64() * 1_000.0
    } else {
        0.0
    };
    let Some(market) = market else {
        return Err(skipped_for_signal(
            signal,
            &format!(
                "Waiting for a fresh subscribed local order book for {}",
                signal.symbol
            ),
        ));
    };
    if require_source_identity && !market_book_has_source_identity(&market, &signal.symbol) {
        return Err(skipped_for_signal(
            signal,
            "Scout-assigned entry requires a fresh source-identified executable book",
        ));
    }
    let bid = market["bids"][0]["price"].as_f64();
    let ask = market["asks"][0]["price"].as_f64();
    let Some((bid, ask)) = bid
        .zip(ask)
        .filter(|(bid, ask)| bid.is_finite() && ask.is_finite() && *bid > 0.0 && *ask >= *bid)
    else {
        return Err(skipped_for_signal(
            signal,
            &format!(
                "No current order book for {}; subscribed and waiting for a fresh book",
                signal.symbol
            ),
        ));
    };
    let mid = bid + (ask - bid) * 0.5;
    Ok(SignalMarketSnapshot {
        market,
        bid,
        ask,
        mid,
        market_cache_lookup_ms,
        market_http_fetch_ms,
    })
}

async fn select_signal_market_book<F, Fut>(
    cached_market: Option<serde_json::Value>,
    now_ms: u64,
    symbol: String,
    require_source_identity: bool,
    fetch_market: F,
) -> (Option<serde_json::Value>, bool)
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Option<serde_json::Value>>,
{
    let cached_is_acceptable = cached_market.as_ref().is_some_and(|market| {
        fresh_market_book(market, now_ms)
            && (!require_source_identity || market_book_has_source_identity(market, &symbol))
    });
    if cached_is_acceptable {
        return (cached_market, false);
    }

    let fetched = fetch_market(symbol.clone()).await.filter(|market| {
        fresh_market_book(market, now_ms)
            && (!require_source_identity || market_book_has_source_identity(market, &symbol))
    });
    (fetched, true)
}

fn fresh_market_book(market: &serde_json::Value, now_ms: u64) -> bool {
    let updated_at = market
        .get("updated_at_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    updated_at > 0 && now_ms.saturating_sub(updated_at) <= 5_000
}

fn market_book_has_source_identity(market: &serde_json::Value, symbol: &str) -> bool {
    let Some(source_epoch) = market
        .get("source_epoch")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Some(source_cursor) = market
        .get("source_cursor")
        .and_then(serde_json::Value::as_u64)
    else {
        return false;
    };
    let Some(source_record_id) = market
        .get("source_record_id")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    !source_epoch.trim().is_empty()
        && source_cursor > 0
        && source_record_id == format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
}

struct FreshSignalCandidates<'a> {
    fresh_directional: Vec<&'a Signal>,
    fresh_directional_count: usize,
    stale_signal_count: usize,
    stalest_signal_age_seconds: u64,
    stale_symbols: Vec<String>,
    non_directional_count: usize,
    position_blocked_count: usize,
    position_block_details: Vec<String>,
}
