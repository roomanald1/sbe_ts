# MR004 focused source-event fixture

`src/rust/strategy/tests/qepr_mr004_parity.rs` pins unified-ledger source opportunity 1084 using the original AVAXUSDT 15-minute candle rows and the exact research aggregation into 2-hour candles. It checks source range-reversal position and 20/100 rolling absolute-return volatility ratio, completed-candle decision boundary, next-open entry timestamp/price, and 16-bar exit boundary followed by the source next-open price.

The event belongs to `family=all,cost_bps=20` in the unified research ledger; it is not evidence of selected-portfolio admission. This is one focused event fixture, not full-history parity or portfolio-ledger reconciliation.

The research script also applies a synchronized cross-sectional eligibility predicate (at least 201 contiguous completed bars, a finite aligned BTC trend, and at least five warmed assets). The canonical MR004 configuration now includes that exact eligibility component and declares the ten source-universe symbols. This bounded fixture supplies only AVAX candles: the local entry and volatility component are checked, while the configured eligibility gate correctly returns false because BTC/peer series are missing. Therefore this is component/timing evidence, not a complete MR004 source-event parity pass; full synchronized-universe inputs remain necessary.

Source hashes and event identity are embedded in `src/rust/strategy/tests/fixtures/qepr_v1/mr004_avax_2h_event_1084.json`. No candidate activation or runtime state changes are involved.
