// Runtime-only indexes over the append-only fill ledger. Warmed at load;
// submissions update only newly appended fills while holding the ledger lock.
#[derive(Default)]
struct LedgerTradeIndex {
    trade_count: usize,
    by_parent: HashMap<String, Vec<usize>>,
    positions: HashMap<Option<String>, BTreeMap<String, Position>>,
    lifecycle_positions: HashMap<(Option<String>, String, String), Position>,
    counts: HashMap<Option<String>, usize>,
    cash_by_quote: BTreeMap<String, f64>,
    fees_by_quote: BTreeMap<String, f64>,
    unknown_fee_fills_by_quote: BTreeMap<String, usize>,
}

impl LedgerTradeIndex {
    fn extend(&mut self, trades: &[PositionTrade]) {
        for (offset, trade) in trades[self.trade_count..].iter().enumerate() {
            if let Some(parent) = &trade.parent_order_id {
                self.by_parent
                    .entry(parent.clone())
                    .or_default()
                    .push(self.trade_count + offset);
            }
            let quote = trade
                .symbol
                .split_once('-')
                .map(|(_, q)| q)
                .unwrap_or_default();
            let notional = trade.quantity * trade.execution_price;
            let cash = if matches!(trade.side, TradeSide::Buy) {
                -notional
            } else {
                notional
            };
            let fee = if trade.fee_known {
                signed_fee_cashflow(trade.fee)
            } else {
                *self
                    .unknown_fee_fills_by_quote
                    .entry(quote.to_owned())
                    .or_default() += 1;
                0.0
            };
            *self.cash_by_quote.entry(quote.to_owned()).or_default() += cash + fee;
            if trade.fee_known {
                *self.fees_by_quote.entry(quote.to_owned()).or_default() -= fee;
            }
            for source in [None, Some(trade.source.clone())] {
                *self.counts.entry(source.clone()).or_default() += 1;
                let lifecycle_key = if source.is_none() {
                    format!("{}:source:{}", position_lifecycle_key(trade), trade.source)
                } else {
                    position_lifecycle_key(trade)
                };
                let lifecycle_id = (source.clone(), trade.symbol.clone(), lifecycle_key);
                let previous_lifecycle = self.lifecycle_positions.get(&lifecycle_id).cloned();
                let lifecycle_position = self
                    .lifecycle_positions
                    .entry(lifecycle_id.clone())
                    .or_insert(Position {
                        symbol: trade.symbol.clone(),
                        quantity: 0.0,
                        average_entry_price: 0.0,
                        realized_pnl: 0.0,
                        entry_fees: 0.0,
                        fees_paid: 0.0,
                        known_fee_fills: 0,
                        unknown_fee_fills: 0,
                        estimated_exit_fee_rate: 0.0,
                        last_trade_timestamp: trade.timestamp,
                    });
                apply_trade(lifecycle_position, trade);
                lifecycle_position.last_trade_timestamp =
                    lifecycle_position.last_trade_timestamp.max(trade.timestamp);
                if lifecycle_position.quantity.abs() <= EPSILON {
                    lifecycle_position.quantity = 0.0;
                    lifecycle_position.average_entry_price = 0.0;
                    lifecycle_position.entry_fees = 0.0;
                }
                let lifecycle_snapshot = lifecycle_position.clone();
                let previous_lifecycle = previous_lifecycle.unwrap_or(Position {
                    symbol: trade.symbol.clone(),
                    quantity: 0.0,
                    average_entry_price: 0.0,
                    realized_pnl: 0.0,
                    entry_fees: 0.0,
                    fees_paid: 0.0,
                    known_fee_fills: 0,
                    unknown_fee_fills: 0,
                    estimated_exit_fee_rate: 0.0,
                    last_trade_timestamp: trade.timestamp,
                });

                let aggregate = self
                    .positions
                    .entry(source.clone())
                    .or_default()
                    .entry(trade.symbol.clone())
                    .or_insert(Position {
                        symbol: trade.symbol.clone(),
                        quantity: 0.0,
                        average_entry_price: 0.0,
                        realized_pnl: 0.0,
                        entry_fees: 0.0,
                        fees_paid: 0.0,
                        known_fee_fills: 0,
                        unknown_fee_fills: 0,
                        estimated_exit_fee_rate: 0.0,
                        last_trade_timestamp: trade.timestamp,
                    });
                // Realized P&L and cumulative fee counters are maintained from
                // lifecycle deltas. Open basis is re-aggregated only across
                // currently open lifecycles, so closed trades cannot alter it.
                aggregate.realized_pnl +=
                    lifecycle_snapshot.realized_pnl - previous_lifecycle.realized_pnl;
                aggregate.fees_paid += lifecycle_snapshot.fees_paid - previous_lifecycle.fees_paid;
                aggregate.known_fee_fills +=
                    lifecycle_snapshot.known_fee_fills - previous_lifecycle.known_fee_fills;
                aggregate.unknown_fee_fills +=
                    lifecycle_snapshot.unknown_fee_fills - previous_lifecycle.unknown_fee_fills;
                aggregate.last_trade_timestamp =
                    aggregate.last_trade_timestamp.max(trade.timestamp);

                let open_lifecycles = self
                    .lifecycle_positions
                    .iter()
                    .filter(|((indexed_source, symbol, _), position)| {
                        indexed_source == &source
                            && symbol == &trade.symbol
                            && position.quantity.abs() > EPSILON
                    })
                    .map(|(_, position)| position)
                    .collect::<Vec<_>>();
                let long_quantity = open_lifecycles
                    .iter()
                    .filter(|position| position.quantity > 0.0)
                    .map(|position| position.quantity)
                    .sum::<f64>();
                let short_quantity = open_lifecycles
                    .iter()
                    .filter(|position| position.quantity < 0.0)
                    .map(|position| position.quantity.abs())
                    .sum::<f64>();
                aggregate.quantity = long_quantity - short_quantity;
                aggregate.average_entry_price = if long_quantity > 0.0 && short_quantity == 0.0 {
                    open_lifecycles
                        .iter()
                        .filter(|position| position.quantity > 0.0)
                        .map(|position| position.quantity * position.average_entry_price)
                        .sum::<f64>()
                        / long_quantity
                } else if short_quantity > 0.0 && long_quantity == 0.0 {
                    open_lifecycles
                        .iter()
                        .filter(|position| position.quantity < 0.0)
                        .map(|position| position.quantity.abs() * position.average_entry_price)
                        .sum::<f64>()
                        / short_quantity
                } else if open_lifecycles.is_empty() {
                    0.0
                } else {
                    f64::NAN
                };
                aggregate.entry_fees = open_lifecycles
                    .iter()
                    .map(|position| position.entry_fees)
                    .sum();
                aggregate.estimated_exit_fee_rate = open_lifecycles
                    .iter()
                    .map(|position| position.estimated_exit_fee_rate)
                    .fold(0.0, f64::max);
            }
        }
        self.trade_count = trades.len();
    }
}

fn with_ledger_trade_index<T>(
    store: &PositionStore,
    ledger: &Ledger,
    read: impl FnOnce(&LedgerTradeIndex) -> T,
) -> T {
    let mut index = store.trade_index.lock().unwrap_or_else(|p| p.into_inner());
    if index.trade_count > ledger.trades.len() {
        // Detached UI snapshots may be older than the authoritative ledger.
        // Never rewind the live index or rebuild it while holding its mutex.
        drop(index);
        let mut old_index = LedgerTradeIndex::default();
        old_index.extend(&ledger.trades);
        return read(&old_index);
    }
    index.extend(&ledger.trades);
    read(&index)
}

fn indexed_position_summary(
    store: &PositionStore,
    ledger: &Ledger,
    source: Option<&str>,
) -> PositionsResponse {
    let source = source.map(str::to_owned);
    with_ledger_trade_index(store, ledger, |index| PositionsResponse {
        positions: index
            .positions
            .get(&source)
            .map(|positions| positions.values().cloned().collect())
            .unwrap_or_default(),
        trade_count: index.counts.get(&source).copied().unwrap_or_default(),
    })
}

#[cfg(test)]
mod trade_index_tests {
    use super::*;

    fn trade(id: &str, side: &str, quantity: f64, source: &str) -> PositionTrade {
        serde_json::from_value(serde_json::json!({
            "id": id, "symbol": "BTC-USDT", "side": side, "quantity": quantity,
            "execution_price": 100.0, "timestamp": 1, "source": source,
            "parent_order_id": id, "fee": -1.0, "fee_currency":"USDT", "fee_known": true, "fee_rate": 0.001
        })).unwrap()
    }

    #[test]
    fn incremental_index_matches_full_replay_and_does_not_double_count() {
        let mut fills = vec![trade("a", "buy", 2.0, "auto")];
        let mut index = LedgerTradeIndex::default();
        index.extend(&fills);
        fills.push(trade("b", "sell", 3.0, "auto"));
        fills.push(trade("c", "buy", 0.5, "manual"));
        index.extend(&fills);
        index.extend(&fills);
        for source in [None, Some("auto".to_owned()), Some("manual".to_owned())] {
            let expected = summarize_positions_from(
                fills
                    .iter()
                    .filter(|t| source.as_deref().is_none_or(|s| t.source == s)),
            );
            let actual = index.positions[&source]
                .values()
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected.positions).unwrap()
            );
            assert_eq!(index.counts[&source], expected.trade_count);
        }
        assert_eq!(index.by_parent["b"], vec![1]);
        assert_eq!(index.cash_by_quote["USDT"], 47.0);
        assert_eq!(index.fees_by_quote["USDT"], 3.0);
        assert_eq!(index.unknown_fee_fills_by_quote.get("USDT"), None);
    }

    #[test]
    fn unknown_fees_are_excluded_from_numeric_maps_and_known_zero_stays_known() {
        let mut unknown = trade("legacy", "buy", 1.0, "manual");
        unknown.fee = 0.0;
        unknown.fee_known = false;
        let mut index = LedgerTradeIndex::default();
        let mut trades = vec![unknown.clone()];
        index.extend(&trades);
        assert_eq!(index.fees_by_quote.get("USDT"), None);
        assert_eq!(index.unknown_fee_fills_by_quote["USDT"], 1);

        let mut known_zero = trade("zero", "sell", 1.0, "manual");
        known_zero.fee = 0.0;
        known_zero.fee_known = true;

        trades.push(known_zero);
        index.extend(&trades);
        assert_eq!(index.cash_by_quote["USDT"], 0.0);
        assert_eq!(index.fees_by_quote.get("USDT"), Some(&0.0));
        assert_eq!(index.unknown_fee_fills_by_quote["USDT"], 1);
        let position = &index.positions[&None]["BTC-USDT"];
        assert_eq!(position.unknown_fee_fills, 1);
        assert_eq!(position.known_fee_fills, 1);
        assert_eq!(position.fees_paid, 0.0);
    }
}
