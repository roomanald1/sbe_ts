async fn poll_news_feed(news: watch::Sender<Arc<NewsFeedSnapshot>>) {
    const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
    const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(15 * 60);
    let mut snapshot = NewsFeedSnapshot { source: "CoinDesk RSS".to_owned(), stale: true, ..NewsFeedSnapshot::default() };
    let client = reqwest::Client::builder()
        .user_agent("sbe-ts-news-ticker/1.0 (RSS reader)")
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    loop {
        let result = async {
            let response = client
                .get("https://www.coindesk.com/arc/outboundfeeds/rss/?outputType=xml")
                .send()
                .await?
                .error_for_status()?;
            response.text().await
        }
        .await;
        let rate_limited = match result {
            Ok(xml) => {
                let timestamp = now_ms();
                let mut articles = parse_news_rss(&xml, timestamp);
                classify_headlines_with_model(&mut articles).await;
                Some((timestamp, articles, None, false))
            }
            Err(error) => {
                let rate_limited = error.status() == Some(reqwest::StatusCode::TOO_MANY_REQUESTS);
                Some((now_ms(), Vec::new(), Some(format!("Could not refresh CoinDesk RSS: {error}")), rate_limited))
            }
        };
        let mut delay = POLL_INTERVAL;
        if let Some((timestamp, articles, error, rate_limited)) = rate_limited {
            if rate_limited {
                delay = RATE_LIMIT_COOLDOWN;
            }
            if let Some(error) = error {
                snapshot.error = Some(error);
                snapshot.stale = true;
            } else if articles.is_empty() {
                snapshot.error = Some("RSS feed returned no parseable articles".to_owned());
                snapshot.stale = true;
            } else {
                snapshot.updated_at_ms = timestamp;
                snapshot.source = "CoinDesk RSS".to_owned();
                snapshot.stale = false;
                snapshot.error = None;
                snapshot.articles = articles;
            }
        }
        news.send_replace(Arc::new(snapshot.clone()));
        tokio::time::sleep(delay).await;
    }
}

fn json_number(value: &serde_json::Value, field: &str) -> Option<f64> {
    value
        .get(field)?
        .as_str()?
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn json_timestamp_ms(value: &serde_json::Value, field: &str) -> Option<u64> {
    value.get(field)?.as_str()?.parse::<u64>().ok()
}

async fn okx_first(
    client: &reqwest::Client,
    path: &str,
    query: &[(&str, &str)],
) -> Option<serde_json::Value> {
    let query = query
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let response = client
        .get(format!("https://www.okx.com{path}?{query}"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json::<serde_json::Value>()
        .await
        .ok()?;
    if response.get("code")?.as_str()? != "0" {
        return None;
    }
    response.get("data")?.as_array()?.first().cloned()
}

async fn okx_data(
    client: &reqwest::Client,
    path: &str,
    query: &[(&str, &str)],
) -> Option<Vec<serde_json::Value>> {
    let query = query
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let response = client
        .get(format!("https://www.okx.com{path}?{query}"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json::<serde_json::Value>()
        .await
        .ok()?;
    if response.get("code")?.as_str()? != "0" {
        return None;
    }
    response.get("data")?.as_array().cloned()
}

fn option_volatility_summary(
    rows: &[serde_json::Value],
    now: u64,
) -> (Option<f64>, Option<f64>, Option<u64>) {
    let days_now = 86_400_000.0;
    let options = rows
        .iter()
        .filter_map(|row| {
            let expiry = row.get("expTime")?.as_str()?.parse::<u64>().ok()?;
            let days = expiry.saturating_sub(now) as f64 / days_now;
            if !(7.0..=60.0).contains(&days) {
                return None;
            }
            Some((
                row.get("optType")?.as_str()?.to_owned(),
                json_number(row, "delta")?,
                json_number(row, "markVol")?,
                expiry,
                days,
            ))
        })
        .collect::<Vec<_>>();
    let select = |kind: &str, target_delta: f64| {
        options
            .iter()
            .filter(|(option_type, _, _, _, _)| option_type == kind)
            .min_by(|a, b| {
                let score_a = (a.4 - 30.0).abs() + (a.1.abs() - target_delta).abs() * 30.0;
                let score_b = (b.4 - 30.0).abs() + (b.1.abs() - target_delta).abs() * 30.0;
                score_a.total_cmp(&score_b)
            })
    };
    let call_atm = select("C", 0.5);
    let put_atm = select("P", 0.5);
    let iv = call_atm
        .zip(put_atm)
        .map(|(call, put)| call.2 + (put.2 - call.2) * 0.5)
        .or_else(|| call_atm.map(|row| row.2))
        .or_else(|| put_atm.map(|row| row.2));
    let call_25d = select("C", 0.25);
    let put_25d = select("P", 0.25);
    let skew = put_25d.zip(call_25d).map(|(put, call)| put.2 - call.2);
    let expiry = call_atm
        .map(|row| row.3)
        .or_else(|| put_atm.map(|row| row.3));
    (iv, skew, expiry)
}

async fn poll_external_market_features(store: SignalStore) {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut previous_open_interest = HashMap::<String, f64>::new();
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        for underlying in ["BTC", "ETH"] {
            let swap = format!("{underlying}-USDT-SWAP");
            let spot_index = format!("{underlying}-USDT");
            let option_underlying = format!("{underlying}-USD");
            let funding_q = [("instId", swap.as_str())];
            let oi_q = [("instType", "SWAP"), ("instId", swap.as_str())];
            let mark_q = [("instType", "SWAP"), ("instId", swap.as_str())];
            let index_q = [("instId", spot_index.as_str())];
            let options_q = [("uly", option_underlying.as_str())];
            let (funding, oi, mark, index, options) = tokio::join!(
                okx_first(&client, "/api/v5/public/funding-rate", &funding_q),
                okx_first(&client, "/api/v5/public/open-interest", &oi_q),
                okx_first(&client, "/api/v5/public/mark-price", &mark_q),
                okx_first(&client, "/api/v5/market/index-tickers", &index_q),
                okx_data(&client, "/api/v5/public/opt-summary", &options_q),
            );
            let timestamp = now_ms();
            let open_interest_contracts = oi.as_ref().and_then(|row| json_number(row, "oi"));
            let open_interest_change_percent = open_interest_contracts.and_then(|current| {
                let change = previous_open_interest
                    .insert(underlying.to_owned(), current)
                    .map(|previous| (current / previous - 1.0) * 100.0);
                change.filter(|value| value.is_finite())
            });
            let mark_price = mark.as_ref().and_then(|row| json_number(row, "markPx"));
            let index_price = index.as_ref().and_then(|row| json_number(row, "idxPx"));
            let option_summary = options
                .as_deref()
                .map(|rows| option_volatility_summary(rows, timestamp))
                .unwrap_or((None, None, None));
            let features = ExternalMarketFeatures {
                underlying: underlying.to_owned(),
                timestamp,
                source_venue: "OKX".to_owned(),
                swap_instrument: swap,
                funding_rate: funding
                    .as_ref()
                    .and_then(|row| json_number(row, "fundingRate")),
                predicted_funding_rate: funding
                    .as_ref()
                    .and_then(|row| json_number(row, "fundingRate")),
                funding_rate_unit: funding
                    .as_ref()
                    .and_then(|row| json_number(row, "fundingRate"))
                    .map(|_| "fraction".to_owned()),
                next_funding_rate: funding
                    .as_ref()
                    .and_then(|row| json_number(row, "nextFundingRate")),
                settlement_funding_rate: funding
                    .as_ref()
                    .and_then(|row| json_number(row, "settFundingRate")),
                funding_settlement_state: funding
                    .as_ref()
                    .and_then(|row| row.get("settState"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                funding_source_timestamp_ms: funding
                    .as_ref()
                    .and_then(|row| json_timestamp_ms(row, "ts")),
                funding_settlement_timestamp_ms: funding
                    .as_ref()
                    .and_then(|row| json_timestamp_ms(row, "fundingTime")),
                open_interest_contracts,
                open_interest_currency: oi.as_ref().and_then(|row| json_number(row, "oiCcy")),
                open_interest_contract_unit: open_interest_contracts.map(|_| "contract".to_owned()),
                open_interest_currency_unit: oi
                    .as_ref()
                    .and_then(|row| json_number(row, "oiCcy"))
                    .map(|_| underlying.to_owned()),
                open_interest_change_percent,
                open_interest_source_timestamp_ms: oi
                    .as_ref()
                    .and_then(|row| json_timestamp_ms(row, "ts")),
                mark_price,
                mark_price_source_timestamp_ms: mark
                    .as_ref()
                    .and_then(|row| json_timestamp_ms(row, "ts")),
                index_price,
                index_price_source_timestamp_ms: index
                    .as_ref()
                    .and_then(|row| json_timestamp_ms(row, "ts")),
                perp_basis_bps: mark_price
                    .zip(index_price)
                    .filter(|(_, index)| *index > 0.0)
                    .map(|(mark, index)| (mark / index - 1.0) * 10_000.0),
                price_quote_currency: (mark_price.is_some() || index_price.is_some())
                    .then(|| "USDT".to_owned()),
                options_atm_iv: option_summary.0,
                options_25d_skew: option_summary.1,
                options_expiry_timestamp: option_summary.2,
            };
            let has_data = features.funding_rate.is_some()
                || features.open_interest_contracts.is_some()
                || features.mark_price.is_some()
                || features.options_atm_iv.is_some()
                || features.options_25d_skew.is_some();
            if has_data {
                if let Err(error) = store.append_external_market_features(&features).await {
                    crate::service_log!(
                        "ERROR",
                        "Failed to store {underlying} derivatives/options context: {error}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod external_market_helper_tests {
    use super::*;

    #[test]
    fn json_number_accepts_only_finite_numeric_strings() {
        assert_eq!(
            json_number(&serde_json::json!({"v":"1.25"}), "v"),
            Some(1.25)
        );
        assert_eq!(json_number(&serde_json::json!({"v":"NaN"}), "v"), None);
        assert_eq!(json_number(&serde_json::json!({"v":1.25}), "v"), None);
        assert_eq!(json_number(&serde_json::json!({}), "v"), None);
    }

    #[test]
    fn option_summary_filters_expiry_and_calculates_atm_volatility_and_skew() {
        let now = 1_000_000_u64;
        let rows = vec![
            serde_json::json!({"expTime":(now + 30 * 86_400_000).to_string(),"optType":"C","delta":"0.50","markVol":"0.60"}),
            serde_json::json!({"expTime":(now + 30 * 86_400_000).to_string(),"optType":"P","delta":"-0.50","markVol":"0.70"}),
            serde_json::json!({"expTime":(now + 30 * 86_400_000).to_string(),"optType":"C","delta":"0.25","markVol":"0.80"}),
            serde_json::json!({"expTime":(now + 30 * 86_400_000).to_string(),"optType":"P","delta":"-0.25","markVol":"0.95"}),
            serde_json::json!({"expTime":(now + 2 * 86_400_000).to_string(),"optType":"C","delta":"0.50","markVol":"9.0"}),
        ];
        let (iv, skew, expiry) = option_volatility_summary(&rows, now);
        assert!((iv.unwrap() - 0.65).abs() < 1e-12);
        assert!((skew.unwrap() - 0.15).abs() < 1e-12);
        assert_eq!(expiry, Some(now + 30 * 86_400_000));
    }

    #[test]
    fn json_timestamp_requires_a_valid_string_millisecond_value() {
        assert_eq!(
            json_timestamp_ms(&serde_json::json!({"ts":"1743588686291"}), "ts"),
            Some(1_743_588_686_291)
        );
        assert_eq!(json_timestamp_ms(&serde_json::json!({"ts":42}), "ts"), None);
        assert_eq!(
            json_timestamp_ms(&serde_json::json!({"ts":"-1"}), "ts"),
            None
        );
        assert_eq!(
            json_timestamp_ms(&serde_json::json!({"ts":"NaN"}), "ts"),
            None
        );
    }

    #[test]
    fn funding_projection_distinguishes_forecast_settlement_and_source_time() {
        let row = serde_json::json!({
            "fundingRate":"0.001",
            "settFundingRate":"0.0008",
            "settState":"processing",
            "fundingTime":"1743609600000",
            "ts":"1743588686291"
        });
        assert_eq!(json_number(&row, "fundingRate"), Some(0.001));
        assert_eq!(json_number(&row, "settFundingRate"), Some(0.0008));
        assert_eq!(row["settState"].as_str(), Some("processing"));
        assert_eq!(
            json_timestamp_ms(&row, "fundingTime"),
            Some(1_743_609_600_000)
        );
        assert_eq!(json_timestamp_ms(&row, "ts"), Some(1_743_588_686_291));
    }
}
