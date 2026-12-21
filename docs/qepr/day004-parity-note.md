# DAY004 source-backed parity fixture

DAY004 is the frozen daily ETHUSDT long candidate with `ETH close > SMA50`, gated by `BTC close > SMA200`. Its exit is signal invalidation, evaluated on a completed daily candle and executed at the next open.

## Pinned evidence

The fixture `src/rust/strategy/tests/fixtures/qepr_v1/day004_eth_btc_sma_parity_event_10224.json` pins the source rows and research-stage records used by `src/rust/strategy/tests/qepr_day004_parity.rs`:

- Daily candle inputs: `research/autotrader/data/binance_spot_candidates_16_daily/ETHUSDT-1d.json` (SHA-256 `ece45e00eebe4e168da0212f605390c1ed09cbb419bfaa2ea54b9292bc0f26b6`) and `BTCUSDT-1d.json` (SHA-256 `22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b`). Both hashes match the daily family manifest's `daily_input_sha256` entries.
- Source manifest: `research/autotrader/data/binance_spot_candidates_16_daily/manifest.json` (SHA-256 `0e17978caab89e9cf66372becb466a77de55af8299fcd64655d2c8f5d88f6ea3`).
- Research rule implementation: `/home/ronnie/qepr/tools/portfolio_daily.py` (SHA-256 `c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050`).
- The selected source event is DAY004/ETHUSDT at decision and entry time `1673654400000`, with next-open entry `1451.21`; its first invalidation candle closes at `1677888000000`, with next-open exit `1569.45` after 49 bars.
- Unified ledger row `10224` has the same event identity under `family=all,cost_bps=20`. This is an event-stage mapping only. It does **not** establish that the event was admitted as a portfolio trade.

## Assertions

The fixture test checks the authoritative ETH and BTC SMA values, simultaneous completed-candle alignment, and that evaluation one millisecond before the completed boundary cannot consume the current ETH candle. It then checks the source next-open entry, the first ETH SMA50 invalidation while BTC remains above SMA200, the next-open exit, and the source-event-to-ledger mapping.

The 100 ETH and 250 BTC raw rows are copied from the hashed inputs with their source row indices and decimal strings retained. The fixture therefore exercises the evaluator against pinned research candles rather than generated price paths.

## Scope and remaining limits

This is a deterministic DAY004 rule/event parity fixture, not complete candidate-history parity and not paper-execution admission evidence. It does not resolve candidate sizing, exchange symbol filters, or trusted execution risk contracts. It also does not establish reconciliation of all source events, selected opportunities, overlap-filtered trades, or actually admitted portfolio trades. Those remain separate gates. No candidate is enabled by this fixture.

Focused test command for the coordinator to run:

```sh
cargo test --manifest-path src/rust/strategy/Cargo.toml --test qepr_day004_parity
```
