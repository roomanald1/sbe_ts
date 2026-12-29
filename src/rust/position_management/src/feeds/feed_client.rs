use anyhow::{Context, Result};
use bytes::Bytes;
use feed_handlers::okx::connectivity::{OkxInstrumentFilters, OkxInstrumentType};
use futures_util::{Stream, StreamExt};
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use std::pin::Pin;

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

#[derive(Clone, Debug)]
pub struct OkxInstrumentFilterSnapshot {
    pub source_id: String,
    pub instrument_type: OkxInstrumentType,
    pub observed_at_utc_ms: u64,
    pub valid_until_utc_ms: u64,
    pub filters: Vec<OkxInstrumentFilters>,
}

pub async fn stream(request: String) -> Result<ByteStream> {
    let url = std::env::var("FEED_HANDLERS_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
    let client = RSocketFactory::connect()
        .transport(WebsocketClientTransport::from(url.as_str()))
        .acceptor(Box::new(|| Box::new(EchoRSocket)))
        .start()
        .await
        .context("FeedHandlers RSocket connection failed")?;
    let source = client.request_stream(Payload::builder().set_data_utf8(&request).build());
    Ok(Box::pin(source.map(move |item| {
        // Keep the RSocket connection alive for as long as the stream is polled.
        let _client = &client;
        item.map_err(anyhow::Error::from).and_then(|payload| {
            payload
                .data()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("FeedHandlers returned an empty payload"))
        })
    })))
}

/// Use the existing FeedHandlers RSocket connection and catalogue route to
/// obtain the exact public filters for an explicitly selected instType.
pub async fn get_okx_instrument_filters(
    instrument_type: OkxInstrumentType,
) -> Result<Vec<OkxInstrumentFilters>> {
    Ok(get_okx_instrument_filter_snapshot(instrument_type)
        .await?
        .filters)
}

pub async fn get_okx_instrument_filter_snapshot(
    instrument_type: OkxInstrumentType,
) -> Result<OkxInstrumentFilterSnapshot> {
    let request = format!("instruments:list:{}", instrument_type.as_okx_parameter());
    let url = std::env::var("FEED_HANDLERS_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
    let client = RSocketFactory::connect()
        .transport(WebsocketClientTransport::from(url.as_str()))
        .acceptor(Box::new(|| Box::new(EchoRSocket)))
        .start()
        .await
        .context("FeedHandlers RSocket connection failed")?;
    let response = client
        .request_response(Payload::builder().set_data_utf8(&request).build())
        .await
        .context("FeedHandlers instrument catalogue request failed")?
        .ok_or_else(|| anyhow::anyhow!("FeedHandlers returned no catalogue response"))?;
    let data = response
        .data()
        .ok_or_else(|| anyhow::anyhow!("FeedHandlers returned an empty catalogue payload"))?;
    let body: serde_json::Value = serde_json::from_slice(data)?;
    let source_id = body
        .get("source_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("FeedHandlers catalogue response is missing source_id"))?
        .to_owned();
    let response_instrument_type = body
        .get("instrument_type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            anyhow::anyhow!("FeedHandlers catalogue response is missing instrument_type")
        })?;
    anyhow::ensure!(
        response_instrument_type == instrument_type.as_okx_parameter(),
        "FeedHandlers returned a different instrument type"
    );
    let observed_at_utc_ms = body
        .get("observed_at_utc_ms")
        .and_then(serde_json::Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            anyhow::anyhow!("FeedHandlers catalogue response has invalid observation time")
        })?;
    let valid_until_utc_ms = body
        .get("valid_until_utc_ms")
        .and_then(serde_json::Value::as_u64)
        .filter(|value| *value > observed_at_utc_ms)
        .ok_or_else(|| anyhow::anyhow!("FeedHandlers catalogue response has invalid expiry"))?;
    let instruments = body
        .get("instruments")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("FeedHandlers catalogue response is missing instruments"))?;
    let filters = instruments
        .iter()
        .map(parse_okx_instrument_filter)
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(
        !filters.is_empty(),
        "FeedHandlers returned no authoritative instrument filters"
    );
    Ok(OkxInstrumentFilterSnapshot {
        source_id,
        instrument_type,
        observed_at_utc_ms,
        valid_until_utc_ms,
        filters,
    })
}

fn parse_okx_instrument_filter(value: &serde_json::Value) -> Result<OkxInstrumentFilters> {
    let required = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("FeedHandlers instrument filter is missing {name}"))
    };
    let optional = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    Ok(OkxInstrumentFilters {
        symbol: required("symbol")?,
        instrument_type: required("instType")?,
        status: required("state")?,
        tick_size: required("tickSz")?,
        lot_size: required("lotSz")?,
        minimum_size: required("minSz")?,
        minimum_notional: optional("minNotional"),
        contract_type: optional("ctType"),
        contract_value: optional("ctVal"),
        base_currency: optional("baseCcy"),
        quote_currency: optional("quoteCcy"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_filter_parser_preserves_authoritative_decimal_strings() {
        let filter = parse_okx_instrument_filter(&serde_json::json!({
            "instId": "BTC-USDT",
            "symbol": "BTC-USDT",
            "instType": "SPOT",
            "state": "live",
            "tickSz": "0.01",
            "lotSz": "0.001",
            "minSz": "0.01",
            "baseCcy": "BTC",
            "quoteCcy": "USDT"
        }))
        .unwrap();

        assert_eq!(filter.instrument_type, "SPOT");
        assert_eq!(filter.minimum_size, "0.01");
        assert_eq!(filter.lot_size, "0.001");
        assert_eq!(filter.tick_size, "0.01");
        assert_eq!(filter.minimum_notional, None);
    }

    #[test]
    fn catalogue_filter_parser_rejects_incomplete_published_filters() {
        assert!(
            parse_okx_instrument_filter(&serde_json::json!({
                "symbol": "BTC-USDT",
                "instType": "SPOT",
                "state": "live",
                "tickSz": "0.01",
                "lotSz": "0.001"
            }))
            .is_err()
        );
    }
}
