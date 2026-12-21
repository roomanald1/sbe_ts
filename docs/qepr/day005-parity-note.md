# DAY005 BNB/SMA100 source-candle parity sample

`src/rust/strategy/tests/fixtures/qepr_v1/day005_bnb_sma100_event_10253.json` pins 102 exact BNBUSDT daily OHLCV source rows around one DAY005 research event. Its input hash (`628f13a9…bb80f0b`) exactly matches `portfolio-daily-v1/manifest.json`'s `daily_input_sha256["BNBUSDT-1d.json"]`; the data file is `research/autotrader/data/binance_spot_candidates_16_daily/BNBUSDT-1d.json`. Raw OHLCV decimal text is retained in the fixture and converted to `f64` only in the Rust test.

The candidate rule comes from `/home/ronnie/qepr/tools/portfolio_daily.py` (pinned SHA-256 in the fixture): for BNB, `BNB_SMA100` is `close > simple rolling mean of 100 daily closes`; the candidate descriptor labels both entry and gate `BNB_SMA100`. The rule is an explicit daily research variant, not a claim of production/native strategy parity.

The test separately verifies:

- SMA100 and active state on the prior completed signal candle.
- A one-millisecond-before-boundary evaluation excludes that candle and fails warmup closed; at the boundary, the completed signal is eligible.
- Next-open entry timestamp and source open price.
- The first completed false signal, its signal-invalidation trigger, and the following next-open exit timestamp/price/hold bars.
- Same candidate/symbol/entry/exit event identity in the daily research output and a `family=all,cost_bps=20` row of `portfolio-unified-v1/reference_trades.csv` (ledger ID 10253).

That row establishes a stage-level event mapping only. It does **not** prove that this individual event was actually admitted by a portfolio executor. `selected_portfolio.csv` records DAY005 candidate-level selection statistics (rank 22, 30 trades, zero overlap); that is not an event-admission receipt. The daily family manifest marks its own reconciliation as `not performed: explicit variants`, and its candidate event set is distinct from portfolio-admitted opportunities. No event-count equality or full-candidate parity is claimed.
