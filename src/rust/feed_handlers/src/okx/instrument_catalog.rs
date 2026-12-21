pub async fn get_instrument_data() -> Result<Vec<String>> {
    let request_url = "https://www.okx.com/api/v5/market/tickers?instType=SPOT";
    crate::service_log!("INFO", "{}", request_url);

    let client = reqwest::Client::new();
    fetch_instrument_data(&client, request_url).await
}

async fn fetch_instrument_data(client: &reqwest::Client, request_url: &str) -> Result<Vec<String>> {
    let response = client
        .get(request_url)
        .header(USER_AGENT, "rust-web-api-client")
        .send()
        .await?
        .error_for_status()?;

    let json: Value = serde_json::from_str(&response.text().await?)?;

    let tickers = response_data(&json, "OKX spot tickers response is missing data")?;
    select_top_instruments(tickers)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkxInstrumentType {
    Spot,
    Margin,
    Swap,
    Futures,
    Option,
}

impl OkxInstrumentType {
    pub const fn as_okx_parameter(self) -> &'static str {
        match self {
            Self::Spot => "SPOT",
            Self::Margin => "MARGIN",
            Self::Swap => "SWAP",
            Self::Futures => "FUTURES",
            Self::Option => "OPTION",
        }
    }

    pub fn parse_route(route: &str) -> Option<Self> {
        match route {
            "instruments:list" | "instruments:list:SPOT" => Some(Self::Spot),
            "instruments:list:MARGIN" => Some(Self::Margin),
            "instruments:list:SWAP" => Some(Self::Swap),
            "instruments:list:FUTURES" => Some(Self::Futures),
            "instruments:list:OPTION" => Some(Self::Option),
            _ => None,
        }
    }
}

/// Exchange-published instrument constraints. Values stay decimal strings so
/// downstream order validation does not lose the venue's exact precision.
/// OKX's public instruments endpoint publishes minSz, but not a minNotional
/// field; do not infer notional constraints from lotSz or tickSz.
#[derive(Clone, Debug, serde::Serialize)]
pub struct OkxInstrumentFilters {
    pub symbol: String,
    #[serde(rename = "instType")]
    pub instrument_type: String,
    #[serde(rename = "state")]
    pub status: String,
    #[serde(rename = "tickSz")]
    pub tick_size: String,
    #[serde(rename = "lotSz")]
    pub lot_size: String,
    #[serde(rename = "minSz")]
    pub minimum_size: String,
    #[serde(rename = "minNotional", skip_serializing_if = "Option::is_none")]
    pub minimum_notional: Option<String>,
    #[serde(rename = "ctType", skip_serializing_if = "Option::is_none")]
    pub contract_type: Option<String>,
    #[serde(rename = "ctVal", skip_serializing_if = "Option::is_none")]
    pub contract_value: Option<String>,
    #[serde(rename = "baseCcy", skip_serializing_if = "Option::is_none")]
    pub base_currency: Option<String>,
    #[serde(rename = "quoteCcy", skip_serializing_if = "Option::is_none")]
    pub quote_currency: Option<String>,
}

impl OkxInstrumentFilters {
    pub fn supports_order_status(&self, order_kind: OkxOrderKind) -> bool {
        match self.status.as_str() {
            "live" => true,
            "post_only" => order_kind == OkxOrderKind::PostOnly,
            _ => false,
        }
    }

    /// Validate decimal values against the exact published minimum and step.
    /// `limit_price=None` represents a market order, whose quantity still has
    /// to satisfy the exchange's minimum and lot increment.
    pub fn validate_order_values(
        &self,
        quantity: &str,
        limit_price: Option<&str>,
    ) -> Result<(), OkxFilterViolation> {
        let quantity = DecimalValue::parse(quantity).ok_or(OkxFilterViolation::InvalidValue)?;
        let minimum = DecimalValue::parse(&self.minimum_size)
            .ok_or(OkxFilterViolation::InvalidPublishedFilter)?;
        let lot = DecimalValue::parse(&self.lot_size)
            .ok_or(OkxFilterViolation::InvalidPublishedFilter)?;
        if !quantity.is_positive() || !quantity.is_at_least(minimum) {
            return Err(OkxFilterViolation::BelowMinimumSize);
        }
        if !quantity.is_multiple_of(lot) {
            return Err(OkxFilterViolation::QuantityStepMismatch);
        }
        if let Some(price_text) = limit_price {
            let price = DecimalValue::parse(price_text).ok_or(OkxFilterViolation::InvalidValue)?;
            let tick = DecimalValue::parse(&self.tick_size)
                .ok_or(OkxFilterViolation::InvalidPublishedFilter)?;
            if !price.is_positive() {
                return Err(OkxFilterViolation::InvalidValue);
            }
            if !price.is_multiple_of(tick) {
                return Err(OkxFilterViolation::PriceStepMismatch);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkxOrderKind {
    Market,
    Limit,
    PostOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkxFilterViolation {
    InvalidValue,
    InvalidPublishedFilter,
    BelowMinimumSize,
    QuantityStepMismatch,
    PriceStepMismatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DecimalValue {
    coefficient: i128,
    scale: u32,
}

impl DecimalValue {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let (mantissa, exponent) = match text.find(['e', 'E']) {
            Some(index) => {
                let exponent = text.get(index + 1..)?.parse::<i32>().ok()?;
                (text.get(..index)?, exponent)
            }
            None => (text, 0),
        };
        if !(-18..=18).contains(&exponent) {
            return None;
        }
        let (negative, unsigned) = match mantissa.as_bytes().first()? {
            b'-' => (true, mantissa.get(1..)?),
            b'+' => (false, mantissa.get(1..)?),
            _ => (false, mantissa),
        };
        let mut split = unsigned.split('.');
        let whole = split.next()?;
        let fraction = split.next().unwrap_or("");
        if split.next().is_some()
            || whole.is_empty() && fraction.is_empty()
            || !whole.bytes().all(|byte| byte.is_ascii_digit())
            || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let digits = format!("{whole}{fraction}");
        let mut coefficient = digits.parse::<i128>().ok()?;
        if negative {
            coefficient = coefficient.checked_neg()?;
        }
        let mut scale = i32::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
        if scale < 0 {
            coefficient = coefficient.checked_mul(pow10(u32::try_from(-scale).ok()?)?)?;
            scale = 0;
        }
        if scale > 18 {
            return None;
        }
        Some(Self {
            coefficient,
            scale: u32::try_from(scale).ok()?,
        })
    }

    fn is_positive(self) -> bool {
        self.coefficient > 0
    }

    fn scaled(self, scale: u32) -> Option<i128> {
        if scale < self.scale {
            return None;
        }
        self.coefficient
            .checked_mul(pow10(scale.checked_sub(self.scale)?)?)
    }

    fn is_at_least(self, other: Self) -> bool {
        let scale = self.scale.max(other.scale);
        self.scaled(scale)
            .zip(other.scaled(scale))
            .is_some_and(|(left, right)| left >= right)
    }

    fn is_multiple_of(self, step: Self) -> bool {
        if !step.is_positive() {
            return false;
        }
        let scale = self.scale.max(step.scale);
        self.scaled(scale)
            .zip(step.scaled(scale))
            .is_some_and(|(value, step)| step > 0 && value % step == 0)
    }
}

fn pow10(power: u32) -> Option<i128> {
    (0..power).try_fold(1_i128, |value, _| value.checked_mul(10))
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SpotInstrumentPrecision {
    pub symbol: String,
    #[serde(rename = "tickSz")]
    pub tick_size: String,
    #[serde(rename = "lotSz")]
    pub lot_size: String,
}

pub async fn get_spot_instrument_precisions() -> Result<Vec<SpotInstrumentPrecision>> {
    get_spot_instrument_filters().await.map(|filters| {
        filters
            .into_iter()
            .filter(|instrument| instrument.status == "live")
            .map(|instrument| SpotInstrumentPrecision {
                symbol: instrument.symbol,
                tick_size: instrument.tick_size,
                lot_size: instrument.lot_size,
            })
            .collect()
    })
}

pub async fn get_spot_instrument_filters() -> Result<Vec<OkxInstrumentFilters>> {
    get_instrument_filters(OkxInstrumentType::Spot).await
}

pub async fn get_instrument_filters(
    instrument_type: OkxInstrumentType,
) -> Result<Vec<OkxInstrumentFilters>> {
    let client = reqwest::Client::new();
    let request_url = format!(
        "https://www.okx.com/api/v5/public/instruments?instType={}",
        instrument_type.as_okx_parameter()
    );
    fetch_instrument_filters(&client, &request_url, instrument_type).await
}

async fn fetch_instrument_filters(
    client: &reqwest::Client,
    request_url: &str,
    instrument_type: OkxInstrumentType,
) -> Result<Vec<OkxInstrumentFilters>> {
    let response = client
        .get(request_url)
        .header(USER_AGENT, "rust-web-api-client")
        .send()
        .await?
        .error_for_status()?;
    let json: Value = serde_json::from_str(&response.text().await?)?;
    let instruments = response_data(&json, "OKX instruments response is missing data")?;
    parse_instrument_filters(instruments, instrument_type)
}

async fn fetch_spot_instrument_precisions(
    client: &reqwest::Client,
    request_url: &str,
) -> Result<Vec<SpotInstrumentPrecision>> {
    let response = client
        .get(request_url)
        .header(USER_AGENT, "rust-web-api-client")
        .send()
        .await?
        .error_for_status()?;
    let json: Value = serde_json::from_str(&response.text().await?)?;
    let instruments = response_data(&json, "OKX spot instruments response is missing data")?;
    parse_spot_instrument_precisions(instruments)
}

fn parse_spot_instrument_precisions(instruments: &[Value]) -> Result<Vec<SpotInstrumentPrecision>> {
    let mut result = parse_instrument_filters(instruments, OkxInstrumentType::Spot)?
        .into_iter()
        .filter(|instrument| instrument.status == "live")
        .map(|instrument| SpotInstrumentPrecision {
            symbol: instrument.symbol,
            tick_size: instrument.tick_size,
            lot_size: instrument.lot_size,
        })
        .collect::<Vec<_>>();
    result.sort_unstable_by(|a, b| a.symbol.cmp(&b.symbol));
    anyhow::ensure!(
        !result.is_empty(),
        "OKX returned no live spot instrument precisions"
    );
    Ok(result)
}

fn parse_instrument_filters(
    instruments: &[Value],
    instrument_type: OkxInstrumentType,
) -> Result<Vec<OkxInstrumentFilters>> {
    let expected_type = instrument_type.as_okx_parameter();
    let mut result = instruments
        .iter()
        .filter_map(|instrument| {
            let symbol = instrument.get("instId")?.as_str()?;
            let actual_type = instrument.get("instType")?.as_str()?;
            let status = instrument.get("state")?.as_str()?;
            let tick_size = instrument.get("tickSz")?.as_str()?;
            let lot_size = instrument.get("lotSz")?.as_str()?;
            let minimum_size = instrument.get("minSz")?.as_str()?;
            if actual_type != expected_type
                || !symbol.is_ascii()
                || symbol.len() > SYMBOL_LENGTH
                || DecimalValue::parse(tick_size).is_none_or(|value| !value.is_positive())
                || DecimalValue::parse(lot_size).is_none_or(|value| !value.is_positive())
                || DecimalValue::parse(minimum_size).is_none_or(|value| !value.is_positive())
            {
                return None;
            }
            Some(OkxInstrumentFilters {
                symbol: symbol.to_owned(),
                instrument_type: actual_type.to_owned(),
                status: status.to_owned(),
                tick_size: tick_size.to_owned(),
                lot_size: lot_size.to_owned(),
                minimum_size: minimum_size.to_owned(),
                // OKX public instrument metadata does not supply minNotional.
                minimum_notional: instrument
                    .get("minNotional")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                contract_type: instrument
                    .get("ctType")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                contract_value: instrument
                    .get("ctVal")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                base_currency: instrument
                    .get("baseCcy")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                quote_currency: instrument
                    .get("quoteCcy")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect::<Vec<_>>();
    result.sort_unstable_by(|left, right| left.symbol.cmp(&right.symbol));
    result.dedup_by(|left, right| left.symbol == right.symbol);
    anyhow::ensure!(
        !result.is_empty(),
        "OKX returned no valid {} instrument filters",
        expected_type
    );
    Ok(result)
}

pub async fn get_all_spot_instruments() -> Result<Vec<String>> {
    let request_url = "https://www.okx.com/api/v5/public/instruments?instType=SPOT";
    let client = reqwest::Client::new();
    fetch_all_spot_instruments(&client, request_url).await
}

async fn fetch_all_spot_instruments(
    client: &reqwest::Client,
    request_url: &str,
) -> Result<Vec<String>> {
    let response = client
        .get(request_url)
        .header(USER_AGENT, "rust-web-api-client")
        .send()
        .await?
        .error_for_status()?;
    let json: Value = serde_json::from_str(&response.text().await?)?;
    let instruments = response_data(&json, "OKX spot instruments response is missing data")?;
    parse_live_spot_instruments(instruments)
}

fn response_data<'a>(response: &'a Value, error_message: &str) -> Result<&'a [Value]> {
    response
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| anyhow::anyhow!("{error_message}"))
}

fn parse_live_spot_instruments(instruments: &[Value]) -> Result<Vec<String>> {
    let mut symbols = instruments
        .iter()
        .filter_map(|instrument| {
            let symbol = instrument.get("instId")?.as_str()?;
            let is_live = instrument.get("state").and_then(Value::as_str) == Some("live");
            (is_live && symbol.is_ascii() && symbol.len() <= SYMBOL_LENGTH)
                .then(|| symbol.to_owned())
        })
        .collect::<Vec<_>>();
    symbols.sort_unstable();
    symbols.dedup();
    anyhow::ensure!(!symbols.is_empty(), "OKX returned no live spot instruments");
    Ok(symbols)
}

fn select_top_instruments(tickers: &[Value]) -> Result<Vec<String>> {
    let mut instruments = tickers
        .iter()
        .filter_map(|ticker| {
            let instrument = ticker.get("instId")?.as_str()?;
            let volume = ticker.get("volCcy24h")?.as_str()?.parse::<f64>().ok()?;

            (instrument.is_ascii()
                && instrument.len() <= SYMBOL_LENGTH
                && volume.is_finite()
                && volume >= 0.0)
                .then(|| (instrument.to_owned(), volume))
        })
        .collect::<Vec<_>>();
    instruments.sort_by(|(left_id, left_volume), (right_id, right_volume)| {
        right_volume
            .total_cmp(left_volume)
            .then_with(|| left_id.cmp(right_id))
    });
    instruments.truncate(100);

    anyhow::ensure!(
        !instruments.is_empty(),
        "OKX returned no valid spot tickers"
    );

    Ok(instruments
        .into_iter()
        .map(|(instrument, _)| instrument)
        .collect())
}

#[cfg(test)]
mod instrument_catalog_tests {
    use super::{
        DecimalValue, OkxFilterViolation, OkxInstrumentFilters, OkxInstrumentType, OkxOrderKind,
        fetch_all_spot_instruments, fetch_instrument_data, fetch_instrument_filters,
        fetch_spot_instrument_precisions, parse_instrument_filters, parse_live_spot_instruments,
        parse_spot_instrument_precisions, response_data, select_top_instruments,
    };
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn mock_http_response(
        body: &'static str,
        status: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        (format!("http://{address}"), task)
    }

    #[test]
    fn parses_only_live_ascii_instruments_and_sorts_deduplicated_symbols() {
        let rows = vec![
            json!({"instId":"ZED-USDT","state":"live"}),
            json!({"instId":"ABC-USDT","state":"live"}),
            json!({"instId":"ZED-USDT","state":"live"}),
            json!({"instId":"OLD-USDT","state":"suspend"}),
            json!({"instId":"币-USDT","state":"live"}),
        ];
        assert_eq!(
            parse_live_spot_instruments(&rows).unwrap(),
            ["ABC-USDT", "ZED-USDT"]
        );
    }

    #[test]
    fn parses_sorted_precisions_for_live_symbols_only() {
        let rows = vec![
            json!({"instId":"ZED-USDT","instType":"SPOT","state":"live","tickSz":"0.1","lotSz":"1","minSz":"1"}),
            json!({"instId":"OLD-USDT","instType":"SPOT","state":"suspend","tickSz":"0.1","lotSz":"1","minSz":"1"}),
            json!({"instId":"ABC-USDT","instType":"SPOT","state":"live","tickSz":"0.01","lotSz":"0.1","minSz":"0.1"}),
            json!({"instId":"BAD-USDT","instType":"SPOT","state":"live","tickSz":"0.1"}),
        ];
        let parsed = parse_spot_instrument_precisions(&rows).unwrap();
        assert_eq!(
            parsed
                .iter()
                .map(|row| row.symbol.as_str())
                .collect::<Vec<_>>(),
            ["ABC-USDT", "ZED-USDT"]
        );
        assert_eq!(parsed[0].tick_size, "0.01");
        assert_eq!(parsed[0].lot_size, "0.1");
    }

    #[test]
    fn filters_keep_published_constraints_status_and_market_type_without_inference() {
        let rows = vec![
            json!({"instId":"BTC-USDT","instType":"SPOT","state":"live","tickSz":"0.1","lotSz":"0.001","minSz":"0.01","baseCcy":"BTC","quoteCcy":"USDT"}),
            json!({"instId":"BTC-USDT-SWAP","instType":"SWAP","state":"post_only","tickSz":"0.1","lotSz":"1","minSz":"1","ctType":"linear","ctVal":"0.01"}),
        ];
        let spot = parse_instrument_filters(&rows, OkxInstrumentType::Spot).unwrap();
        assert_eq!(spot.len(), 1);
        assert_eq!(spot[0].instrument_type, "SPOT");
        assert_eq!(spot[0].minimum_size, "0.01");
        assert_eq!(spot[0].minimum_notional, None);
        assert_eq!(spot[0].base_currency.as_deref(), Some("BTC"));

        let swap = parse_instrument_filters(&rows, OkxInstrumentType::Swap).unwrap();
        assert_eq!(swap.len(), 1);
        assert_eq!(swap[0].instrument_type, "SWAP");
        assert_eq!(swap[0].contract_type.as_deref(), Some("linear"));
        assert_eq!(swap[0].contract_value.as_deref(), Some("0.01"));
        assert!(swap[0].supports_order_status(OkxOrderKind::PostOnly));
        assert!(!swap[0].supports_order_status(OkxOrderKind::Limit));
        assert!(!spot[0].supports_order_status(OkxOrderKind::PostOnly));
    }

    #[test]
    fn order_filter_adapter_enforces_minimum_and_exact_decimal_steps() {
        let filters = OkxInstrumentFilters {
            symbol: "BTC-USDT".into(),
            instrument_type: "SPOT".into(),
            status: "live".into(),
            tick_size: "0.05".into(),
            lot_size: "0.001".into(),
            minimum_size: "0.01".into(),
            minimum_notional: None,
            contract_type: None,
            contract_value: None,
            base_currency: Some("BTC".into()),
            quote_currency: Some("USDT".into()),
        };
        assert_eq!(filters.validate_order_values("0.01", Some("10.05")), Ok(()));
        assert_eq!(
            filters.validate_order_values("0.009", Some("10.05")),
            Err(OkxFilterViolation::BelowMinimumSize)
        );
        assert_eq!(
            filters.validate_order_values("0.0105", None),
            Err(OkxFilterViolation::QuantityStepMismatch)
        );
        assert_eq!(
            filters.validate_order_values("0.01", Some("10.03")),
            Err(OkxFilterViolation::PriceStepMismatch)
        );
        assert!(
            DecimalValue::parse("1e-8")
                .unwrap()
                .is_multiple_of(DecimalValue::parse("0.00000001").unwrap())
        );
    }

    #[test]
    fn instrument_routes_are_allowlisted_by_exact_okx_instrument_type() {
        assert_eq!(
            OkxInstrumentType::parse_route("instruments:list"),
            Some(OkxInstrumentType::Spot)
        );
        assert_eq!(
            OkxInstrumentType::parse_route("instruments:list:SWAP"),
            Some(OkxInstrumentType::Swap)
        );
        assert_eq!(
            OkxInstrumentType::parse_route("instruments:list:SPOT;SWAP"),
            None
        );
    }

    #[test]
    fn rejects_empty_valid_instrument_sets() {
        assert!(parse_live_spot_instruments(&[json!({"instId":"A","state":"suspend"})]).is_err());
        assert!(parse_spot_instrument_precisions(&[]).is_err());
        assert!(select_top_instruments(&[json!({"instId":"BTC-USDT","volCcy24h":"NaN"})]).is_err());
    }

    #[test]
    fn extracts_data_arrays_and_reports_missing_or_non_array_data() {
        let response = json!({"data":[{"instId":"BTC-USDT"}]});
        assert_eq!(response_data(&response, "missing").unwrap().len(), 1);
        assert!(
            response_data(&json!({}), "missing data")
                .unwrap_err()
                .to_string()
                .contains("missing data")
        );
        assert!(response_data(&json!({"data":null}), "not an array").is_err());
    }

    #[tokio::test]
    async fn fetches_catalog_responses_from_http_and_validates_status_and_payloads() {
        let client = reqwest::Client::new();
        let (url, server) = mock_http_response(
            r#"{"data":[{"instId":"BTC-USDT","volCcy24h":"10"},{"instId":"ETH-USDT","volCcy24h":"20"}]}"#,
            "200 OK",
        )
        .await;
        assert_eq!(
            fetch_instrument_data(&client, &url).await.unwrap(),
            ["ETH-USDT", "BTC-USDT"]
        );
        server.await.unwrap();

        let (url, server) = mock_http_response(
            r#"{"data":[{"instId":"BTC-USDT","instType":"SPOT","state":"live","tickSz":"0.1","lotSz":"1","minSz":"1"}]}"#,
            "200 OK",
        )
        .await;
        let precision = fetch_spot_instrument_precisions(&client, &url)
            .await
            .unwrap();
        assert_eq!(precision[0].symbol, "BTC-USDT");
        server.await.unwrap();

        let (url, server) = mock_http_response(
            r#"{"data":[{"instId":"BTC-USDT-SWAP","instType":"SWAP","state":"live","tickSz":"0.1","lotSz":"1","minSz":"1","ctType":"linear","ctVal":"0.01"}]}"#,
            "200 OK",
        )
        .await;
        let filters = fetch_instrument_filters(&client, &url, OkxInstrumentType::Swap)
            .await
            .unwrap();
        assert_eq!(filters[0].symbol, "BTC-USDT-SWAP");
        server.await.unwrap();

        let (url, server) = mock_http_response(
            r#"{"data":[{"instId":"BTC-USDT","state":"live"},{"instId":"ETH-USDT","state":"live"}]}"#,
            "200 OK",
        )
        .await;
        assert_eq!(
            fetch_all_spot_instruments(&client, &url).await.unwrap(),
            ["BTC-USDT", "ETH-USDT"]
        );
        server.await.unwrap();

        let (url, server) = mock_http_response("{}", "200 OK").await;
        assert!(fetch_instrument_data(&client, &url).await.is_err());
        server.await.unwrap();

        let (url, server) = mock_http_response("{}", "500 Internal Server Error").await;
        assert!(fetch_all_spot_instruments(&client, &url).await.is_err());
        server.await.unwrap();
    }
}
