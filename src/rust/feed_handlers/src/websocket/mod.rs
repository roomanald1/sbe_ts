use anyhow::Result;
use bytes::Bytes;
use dashmap::DashMap;
use futures_util::{Stream, StreamExt};
use rsocket_rust::prelude::*;
use rsocket_rust_transport_websocket::WebsocketServerTransport;
use std::{
    collections::HashSet,
    env,
    pin::Pin,
    sync::{Arc, OnceLock},
};
use tokio::sync::{broadcast, watch};
use tokio::time::{Duration, sleep};

use crate::encoders::{SYMBOL_LENGTH, encode_symbol_price_bytes};
use crate::okx::connectivity::{
    get_all_spot_instruments, get_instrument_data, run_usd_rate_stream, subscribe,
    subscribe_shared_books, subscribe_shared_trades,
};

const PRICE_UPDATE_CAPACITY: usize = 4096;
const TICKER_BATCH_INTERVAL: Duration = Duration::from_millis(10);
const SYMBOL_PRICE_MESSAGE_LENGTH: usize = 56;
const MAX_TICKER_BATCH_MESSAGES: usize = 256;
const TICKER_BATCH_CAPACITY: usize = SYMBOL_PRICE_MESSAGE_LENGTH * MAX_TICKER_BATCH_MESSAGES;
// Generate signals across the full top-volume spot universe so Auto Trader can
// find fresh candidates beyond the first 30 instruments.
const SIGNAL_INSTRUMENT_LIMIT: usize = 100;
static SIGNAL_PRICE_FEEDS: OnceLock<Arc<DashMap<String, broadcast::Sender<Bytes>>>> =
    OnceLock::new();

include!("server.rs");
include!("responder.rs");
include!("stream_lifecycle.rs");
include!("publishers.rs");
include!("trade_stream_requests.rs");
include!("book_stream_requests.rs");
include!("dated_future_stream_requests.rs");
include!("synthetic_feed.rs");

#[cfg(test)]
mod websocket_request_tests {
    use super::{
        is_instrument_list_request, requested_book_instrument, requested_dated_contract,
    };
    use rsocket_rust::prelude::Payload;

    #[tokio::test]
    async fn stream_lifecycle_preserves_payloads_and_ends_cleanly() {
        use super::log_stream_end;
        use futures_util::{StreamExt, stream};

        let payload = Payload::builder().set_data(b"tick".to_vec()).build();
        let mut wrapped = log_stream_end(
            stream::iter(vec![Ok(payload.clone())]),
            "test stream ended".into(),
        );
        let received = wrapped.next().await.unwrap().unwrap();
        assert_eq!(received.data(), payload.data());
        assert!(wrapped.next().await.is_none());
    }

    #[test]
    fn book_and_dated_contract_request_parsers_validate_their_prefixes() {
        let book = Payload::builder()
            .set_data(b"book:SOL-USDT".to_vec())
            .build();
        assert_eq!(requested_book_instrument(&book), Some("SOL-USDT"));
        let dated = Payload::builder()
            .set_data(b"dated-book:BTCUSDT_261225:1798156800000".to_vec())
            .build();
        assert_eq!(
            requested_dated_contract(&dated).map(|(symbol, _)| symbol),
            Some("BTCUSDT_261225")
        );
    }

    #[test]
    fn recognizes_instrument_list_request_response_route() {
        assert!(is_instrument_list_request(
            &Payload::builder()
                .set_data(b"instruments:list".to_vec())
                .build()
        ));
        assert!(!is_instrument_list_request(
            &Payload::builder()
                .set_data(b"instruments:unknown".to_vec())
                .build()
        ));
    }

}
