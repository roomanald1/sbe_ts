//! Source-aware executable top-of-book materialization for dated USDⓈ-M futures.
//!
//! This module consumes the exact-contract snapshot/diff events from
//! `binance_dated_futures`. A new materializer has no usable quote until a
//! synchronized snapshot arrives. Cursor or epoch discontinuities invalidate
//! its state so callers cannot mistake a partial book for an executable mark.

use crate::binance_dated_futures::{DatedFutureDepthEvent, DatedFutureDepthUpdate};
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DatedFutureExecutableQuote {
    pub venue: String,
    pub contract_symbol: String,
    pub expiry_ms: u64,
    pub connection_epoch: String,
    pub source_event_time_ms: u64,
    pub update_id: u64,
    pub record_id: String,
    pub bid_price: String,
    pub bid_quantity: String,
    pub ask_price: String,
    pub ask_quantity: String,
}

impl DatedFutureExecutableQuote {
    /// Source timestamps in the future or older than the caller's freshness
    /// budget are unavailable, rather than usable executable marks.
    pub fn is_fresh_at(&self, now_ms: u64, max_age_ms: u64) -> bool {
        now_ms < self.expiry_ms
            && now_ms >= self.source_event_time_ms
            && now_ms.saturating_sub(self.source_event_time_ms) <= max_age_ms
    }
}

/// Maintains one exact dated contract's synchronized Binance USDⓈ-M book.
/// `expiry_ms` comes from the contract catalog and remains attached to every
/// materialized quote; it is not inferred from a spot instrument.
pub struct DatedFutureBook {
    contract_symbol: String,
    expiry_ms: u64,
    connection_epoch: Option<String>,
    last_update_id: Option<u64>,
    bids: BTreeMap<u128, (String, String)>,
    asks: BTreeMap<u128, (String, String)>,
    latest_quote: Option<DatedFutureExecutableQuote>,
}

impl DatedFutureBook {
    pub fn new(contract_symbol: impl Into<String>, expiry_ms: u64) -> Result<Self> {
        let contract_symbol = contract_symbol.into();
        ensure!(
            is_exact_dated_contract(&contract_symbol),
            "expected exact Binance dated USDⓈ-M contract symbol"
        );
        ensure!(expiry_ms > 0, "dated-contract expiry must be positive");
        Ok(Self {
            contract_symbol,
            expiry_ms,
            connection_epoch: None,
            last_update_id: None,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            latest_quote: None,
        })
    }

    /// Applies one source event. On any invalid event the current book is
    /// discarded; the caller must wait for a new synchronized snapshot.
    pub fn apply(&mut self, event: &DatedFutureDepthEvent) -> Result<DatedFutureExecutableQuote> {
        let result = self.apply_inner(event);
        if result.is_err() {
            self.invalidate();
        }
        result
    }

    pub fn latest_quote(&self) -> Option<&DatedFutureExecutableQuote> {
        self.latest_quote.as_ref()
    }

    pub fn is_synchronized(&self) -> bool {
        self.last_update_id.is_some() && self.latest_quote.is_some()
    }

    fn apply_inner(&mut self, event: &DatedFutureDepthEvent) -> Result<DatedFutureExecutableQuote> {
        match event {
            DatedFutureDepthEvent::SynchronizedSnapshot {
                venue,
                contract_symbol,
                connection_epoch,
                source_event_time_ms,
                snapshot_update_id,
                bridge,
                bids,
                asks,
            } => {
                ensure!(*venue == "BINANCE_USDM", "unexpected dated-future venue");
                ensure!(
                    contract_symbol == &self.contract_symbol,
                    "dated-future contract mismatch"
                );
                ensure!(
                    !connection_epoch.trim().is_empty(),
                    "dated-future connection epoch is missing"
                );
                ensure!(*source_event_time_ms > 0, "source event time is missing");
                ensure!(*snapshot_update_id > 0, "snapshot update ID is missing");
                ensure!(
                    bridge.contract_symbol == self.contract_symbol
                        && bridge.venue == "BINANCE_USDM"
                        && bridge.connection_epoch == *connection_epoch
                        && bridge.source_event_time_ms == *source_event_time_ms,
                    "snapshot bridge identity mismatch"
                );
                let next = snapshot_update_id
                    .checked_add(1)
                    .ok_or_else(|| anyhow!("snapshot update ID overflow"))?;
                ensure!(
                    bridge.first_update_id <= next && bridge.final_update_id >= next,
                    "snapshot bridge does not span the next update ID"
                );
                self.bids.clear();
                self.asks.clear();
                apply_levels(&mut self.bids, bids)?;
                apply_levels(&mut self.asks, asks)?;
                apply_update(&mut self.bids, &mut self.asks, bridge)?;
                self.connection_epoch = Some(connection_epoch.clone());
                self.last_update_id = Some(bridge.final_update_id);
                self.materialize(
                    "BINANCE_USDM",
                    source_event_time_ms.to_owned(),
                    bridge.final_update_id,
                )
            }
            DatedFutureDepthEvent::Update(update) => {
                let expected_epoch = self
                    .connection_epoch
                    .as_deref()
                    .ok_or_else(|| anyhow!("dated-future book awaits synchronized snapshot"))?;
                let last_update_id = self
                    .last_update_id
                    .ok_or_else(|| anyhow!("dated-future book awaits synchronized snapshot"))?;
                let last_source_time_ms = self
                    .latest_quote
                    .as_ref()
                    .map(|quote| quote.source_event_time_ms)
                    .ok_or_else(|| anyhow!("dated-future book awaits synchronized snapshot"))?;
                validate_update(
                    update,
                    &self.contract_symbol,
                    expected_epoch,
                    last_update_id,
                    last_source_time_ms,
                )?;
                apply_update(&mut self.bids, &mut self.asks, update)?;
                self.last_update_id = Some(update.final_update_id);
                self.materialize(
                    update.venue,
                    update.source_event_time_ms,
                    update.final_update_id,
                )
            }
        }
    }

    fn materialize(
        &mut self,
        venue: &str,
        source_event_time_ms: u64,
        update_id: u64,
    ) -> Result<DatedFutureExecutableQuote> {
        ensure!(source_event_time_ms > 0, "source event time is missing");
        let epoch = self
            .connection_epoch
            .as_deref()
            .ok_or_else(|| anyhow!("dated-future book is not synchronized"))?;
        let (_, (bid_price, bid_quantity)) = self
            .bids
            .last_key_value()
            .ok_or_else(|| anyhow!("synchronized dated-future book has no bid"))?;
        let (_, (ask_price, ask_quantity)) = self
            .asks
            .first_key_value()
            .ok_or_else(|| anyhow!("synchronized dated-future book has no ask"))?;
        let bid_units = crate::okx::book::Price::from_decimal(bid_price)?.units();
        let ask_units = crate::okx::book::Price::from_decimal(ask_price)?.units();
        ensure!(
            bid_units < ask_units,
            "dated-future executable book is crossed"
        );
        let quote = DatedFutureExecutableQuote {
            venue: venue.to_owned(),
            contract_symbol: self.contract_symbol.clone(),
            expiry_ms: self.expiry_ms,
            connection_epoch: epoch.to_owned(),
            source_event_time_ms,
            update_id,
            record_id: format!("binance-usdm:{}:{update_id}", epoch),
            bid_price: bid_price.clone(),
            bid_quantity: bid_quantity.clone(),
            ask_price: ask_price.clone(),
            ask_quantity: ask_quantity.clone(),
        };
        self.latest_quote = Some(quote.clone());
        Ok(quote)
    }

    fn invalidate(&mut self) {
        self.connection_epoch = None;
        self.last_update_id = None;
        self.bids.clear();
        self.asks.clear();
        self.latest_quote = None;
    }
}

fn is_exact_dated_contract(symbol: &str) -> bool {
    let Some((pair, expiry)) = symbol.split_once('_') else {
        return false;
    };
    !pair.is_empty()
        && pair
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && expiry.len() == 6
        && expiry.bytes().all(|byte| byte.is_ascii_digit())
}

fn validate_update(
    update: &DatedFutureDepthUpdate,
    expected_contract: &str,
    expected_epoch: &str,
    last_update_id: u64,
    last_source_time_ms: u64,
) -> Result<()> {
    ensure!(
        update.venue == "BINANCE_USDM",
        "unexpected dated-future venue"
    );
    ensure!(
        update.contract_symbol == expected_contract,
        "dated-future contract mismatch"
    );
    ensure!(
        update.connection_epoch == expected_epoch,
        "dated-future connection epoch changed"
    );
    ensure!(
        update.source_event_time_ms > 0,
        "source event time is missing"
    );
    ensure!(
        update.source_event_time_ms >= last_source_time_ms,
        "dated-future source event time regressed"
    );
    let next = last_update_id
        .checked_add(1)
        .ok_or_else(|| anyhow!("dated-future update ID overflow"))?;
    ensure!(
        update.previous_final_update_id == last_update_id
            && update.first_update_id <= next
            && update.final_update_id >= next,
        "dated-future depth update is not cursor-contiguous"
    );
    Ok(())
}

fn apply_update(
    bids: &mut BTreeMap<u128, (String, String)>,
    asks: &mut BTreeMap<u128, (String, String)>,
    update: &DatedFutureDepthUpdate,
) -> Result<()> {
    apply_levels(bids, &update.bids)?;
    apply_levels(asks, &update.asks)?;
    Ok(())
}

fn apply_levels(side: &mut BTreeMap<u128, (String, String)>, levels: &[[String; 2]]) -> Result<()> {
    for [price, quantity] in levels {
        let price_units = crate::okx::book::Price::from_decimal(price)?.units();
        let quantity_units = crate::okx::book::Price::from_decimal(quantity)?.units();
        ensure!(price_units > 0, "depth level price must be positive");
        if quantity_units == 0 {
            side.remove(&price_units);
        } else {
            side.insert(price_units, (price.clone(), quantity.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(rows: &[(&str, &str)]) -> Vec<[String; 2]> {
        rows.iter()
            .map(|(price, quantity)| [(*price).into(), (*quantity).into()])
            .collect()
    }

    fn bridge(epoch: &str) -> DatedFutureDepthUpdate {
        DatedFutureDepthUpdate {
            venue: "BINANCE_USDM",
            contract_symbol: "BTCUSDT_261225".into(),
            connection_epoch: epoch.into(),
            source_event_time_ms: 1_000,
            first_update_id: 11,
            final_update_id: 11,
            previous_final_update_id: 10,
            bids: levels(&[("101.0", "2")]),
            asks: levels(&[("102.0", "3")]),
        }
    }

    fn snapshot(epoch: &str) -> DatedFutureDepthEvent {
        DatedFutureDepthEvent::SynchronizedSnapshot {
            venue: "BINANCE_USDM",
            contract_symbol: "BTCUSDT_261225".into(),
            connection_epoch: epoch.into(),
            source_event_time_ms: 1_000,
            snapshot_update_id: 10,
            bridge: bridge(epoch),
            bids: levels(&[("100", "1")]),
            asks: levels(&[("103", "1")]),
        }
    }

    #[test]
    fn synchronized_snapshot_and_diffs_materialize_exact_contract_quote() {
        let mut book = DatedFutureBook::new("BTCUSDT_261225", 1_797_580_800_000).unwrap();
        let first = book.apply(&snapshot("epoch-a")).unwrap();
        assert_eq!(first.contract_symbol, "BTCUSDT_261225");
        assert_eq!(first.expiry_ms, 1_797_580_800_000);
        assert_eq!(first.bid_price, "101.0");
        assert_eq!(first.ask_price, "102.0");
        assert_eq!(first.update_id, 11);
        assert_eq!(first.record_id, "binance-usdm:epoch-a:11");
        assert!(first.is_fresh_at(1_500, 500));
        assert!(!first.is_fresh_at(1_501, 500));
        assert!(!first.is_fresh_at(999, 500));
        assert!(!first.is_fresh_at(first.expiry_ms, u64::MAX));

        let update = DatedFutureDepthUpdate {
            venue: "BINANCE_USDM",
            contract_symbol: "BTCUSDT_261225".into(),
            connection_epoch: "epoch-a".into(),
            source_event_time_ms: 1_100,
            first_update_id: 12,
            final_update_id: 12,
            previous_final_update_id: 11,
            bids: levels(&[("101.0", "0"), ("100.5", "4")]),
            asks: levels(&[("101.5", "2")]),
        };
        let quote = book.apply(&DatedFutureDepthEvent::Update(update)).unwrap();
        assert_eq!(quote.source_event_time_ms, 1_100);
        assert_eq!(quote.update_id, 12);
        assert_eq!(quote.bid_price, "100.5");
        assert_eq!(quote.ask_price, "101.5");
    }

    #[test]
    fn restart_epoch_or_cursor_gap_invalidates_until_new_synchronized_snapshot() {
        let mut book = DatedFutureBook::new("BTCUSDT_261225", 1_797_580_800_000).unwrap();
        book.apply(&snapshot("epoch-a")).unwrap();
        let mut update = bridge("epoch-b");
        update.first_update_id = 12;
        update.final_update_id = 12;
        update.previous_final_update_id = 11;
        update.source_event_time_ms = 1_100;
        assert!(book.apply(&DatedFutureDepthEvent::Update(update)).is_err());
        assert!(!book.is_synchronized());
        assert!(book.latest_quote().is_none());

        let quote = book.apply(&snapshot("epoch-b")).unwrap();
        assert_eq!(quote.connection_epoch, "epoch-b");
        assert!(book.is_synchronized());

        let mut gap = bridge("epoch-b");
        gap.first_update_id = 13;
        gap.final_update_id = 13;
        gap.previous_final_update_id = 10;
        gap.source_event_time_ms = 1_200;
        assert!(book.apply(&DatedFutureDepthEvent::Update(gap)).is_err());
        assert!(!book.is_synchronized());

        book.apply(&snapshot("epoch-b")).unwrap();
        let mut timestamp_regression = bridge("epoch-b");
        timestamp_regression.first_update_id = 12;
        timestamp_regression.final_update_id = 12;
        timestamp_regression.previous_final_update_id = 11;
        timestamp_regression.source_event_time_ms = 999;
        assert!(
            book.apply(&DatedFutureDepthEvent::Update(timestamp_regression))
                .is_err()
        );
        assert!(!book.is_synchronized());
    }

    #[test]
    fn exact_contract_identity_and_executable_sides_are_required() {
        assert!(DatedFutureBook::new("BTC-USDT", 1).is_err());
        let mut book = DatedFutureBook::new("BTCUSDT_261225", 1).unwrap();
        let mut event = snapshot("epoch-a");
        if let DatedFutureDepthEvent::SynchronizedSnapshot {
            contract_symbol, ..
        } = &mut event
        {
            *contract_symbol = "BTCUSDT_270625".into();
        }
        assert!(book.apply(&event).is_err());
        assert!(!book.is_synchronized());
    }
}
