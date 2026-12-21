# DAY001 historical parity reconciliation

## Finding

The 51-versus-42 difference is a stage boundary, not evidence that the DAY001 source event generator and unified ledger disagree on event values. The daily source emits 51 completed BTC candidate research trades. The 51 rows are carried unchanged into the frozen `portfolio-candles-v1` event input. The unified `all` simulation admits only 42 into its historical reference ledger because it applies its shared capital, symbol exclusivity, and capacity guards while replaying all candidate families. The 20 bps scenario changes P&L, not this DAY001 event count. The final retrospective candidate selector then groups those same 42 admitted ledger events and selects DAY001 at rank 3; it does not restore the nine source events rejected earlier.

The exact `BTCUSDT-1d.json` plus all 15 other daily source files are available at the `portfolio_daily.py` default research data path, and each file hash matches `portfolio-daily-v1/manifest.json`. Raw per-bar signal states are not stored as a frozen output; they were deterministically regenerated from the pinned input and original source implementation for the full-history evaluator regression below.

## Stage-by-stage lineage

| Stage | Durable evidence / operation | DAY001 BTC count | What the count means |
|---|---|---:|---|
| Raw candle inputs | `portfolio_daily.py` loads 16 aligned daily OHLCV inputs and forms `BTC close > SMA(50)`; hashes below match the manifest. | Signal-state count not materialized | Raw active-bar count cannot be read from an artifact without recomputing source signals; no such rerun was done. |
| Candidate research trades | `portfolio-daily-v1/events.csv`; `daily_catalogue.DAY001 = BTC_SMA50`; daily manifest reports 1,367 total newly generated daily trades. | 51 | Completed DAY001/BTC signal-invalidation event rows. These are candidate research trades, not admitted portfolio trades. |
| Family-preserving portfolio input | `portfolio-candles-v1/events.csv` is constructed from the daily report then appends QEPR rows; manifest totals 11,471 daily-stage events + 551 QEPR = 12,022. | 51 | A full-field event join confirms all 51 daily rows are carried unchanged into this input. `portfolio-unified-v1` hashes this exact report archive as its input. |
| Unified accepted ledger (`all`) | `portfolio_unified.py::simulate`, allocation 10%, cap 5, cost scenario 0/20/50 bps; `reference_trades.csv`. | 42 at each cost | Events accepted by the simulated all-family portfolio; 9 of 51 source rows are absent. This is an accounting/simulation admission result, not a real/paper fill record. |
| Unified accepted ledger (`no_qepr`) | Same simulator and cost scenarios with native QEPR excluded. | 43 at each cost | 8 of 51 source rows absent. At the 2024-01-30 DAY001 entry, the no-QEPR replay admits the event but the all-family replay already has five active positions and rejects it on capacity. |
| Final candidate selection | `qepr_final_portfolio_selection.py` reads `family=all,cost_bps=20`, does not subtract the scenario cost a second time, and greedily selects eligible candidate identities by stressed P&L after same-symbol interval overlap exclusion. | 42 attached to candidate DAY001 | `selected_portfolio.csv`: rank 3, 42 trades, gross stressed net P&L 1,927.5541528032431, marginal non-overlap P&L 1,927.554152803243, `overlapping_trades=0`. This selects a candidate profile; it is not a live/paper admission. |

The full unified reference ledger contains 8,499 rows: 1,459 `all` and 1,374 `no_qepr` accepted events in each of the 0/20/50 bps scenarios. For DAY001/BTC the accepted event identity sets are identical across the three cost scenarios (42 for `all`, 43 for `no_qepr`); stressed cost changes P&L, not this event set.

Frozen artifact SHA-256 values: `portfolio-daily-report.zip` = `17f37f37a42dc59a5a62ebce18ea343023569398183eaa610b1184feb32b8acd`; `portfolio-candles-report.zip` = `0619b343946abd03edfc221eeb1b856a1d9fbb2125e88580013049c7e357a290`; `portfolio-unified-report.zip` = `c231c9da14eebeca682d6e18b5bf8c200d76148b29fb37aa34e33a05d47f21f3`.

### Missing DAY001 source rows and admission evidence

The input event identity is `(candidate_id, symbol, decision_ms, entry_ms, exit_ms, entry_open, exit_open)`. Comparing the 51 daily rows with the all-family cost-20 ledger yields 42 exact matches and these nine omitted source events. `simulate` records aggregate rejection counts in scenarios but no per-event rejection records are persisted. The reason classification below is therefore an output-level audit against the exact source guard order and accepted ledger intervals, not a newly run portfolio simulation.

| Entry/decision UTC ms | Exit UTC ms | Audit against prior accepted `all` positions at candidate sort position |
|---:|---:|---|
| 1678752000000 | 1682985600000 | Same-symbol guard: BTCUSDT already active (DAY011). |
| 1683072000000 | 1683504000000 | Same-symbol guard: BTCUSDT already active (DAY011). |
| 1706572800000 | 1706745600000 | Capacity guard: five prior positions active (MT001/LINK, DAY010/ADA, DAY010/AVAX, DAY007/TRX, DAY007/ETC); this event appears in no-QEPR but not all-family ledger. |
| 1721088000000 | 1722643200000 | Capacity guard: five active positions. |
| 1724457600000 | 1724803200000 | Capacity guard: five active positions. |
| 1738627200000 | 1738713600000 | Same-symbol guard: BTCUSDT already active (DAY011). |
| 1755907200000 | 1755993600000 | Capacity guard: five active positions. |
| 1759190400000 | 1760140800000 | Capacity guard: five active positions. |
| 1767398400000 | 1768953600000 | Capacity guard: five active positions. |

The three same-symbol exclusions and six capacity exclusions are consistent with the simulator’s observed order: settle positions ending at/before entry; reject insolvent; reject an already-active symbol; reject when `len(active) >= cap`; then size/open. The final candidate-selection overlap metric is separate: after unified admission it found no overlapping DAY001 BTC P&L against the two previously selected profiles.

## Raw input provenance

`portfolio_daily.py` resolves these filenames under `/home/ronnie/dev/sbe_ts/research/autotrader/data/binance_spot_candidates_16_daily/`. Every current file hash below was checked against `daily_input_sha256` in `/mnt/t/Trading/Research/portfolio-daily-v1/manifest.json`; all matched. The script validates daily continuity, aligned midnight timestamps, finite positive OHLCV values, a common calendar across the 16-symbol universe, and a 200-bar warmup.

| Raw daily file | Manifest SHA-256 | Check |
|---|---|---|
| `BTCUSDT-1d.json` | `22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b` | matches |
| `ETHUSDT-1d.json` | `ece45e00eebe4e168da0212f605390c1ed09cbb419bfaa2ea54b9292bc0f26b6` | matches |
| `BNBUSDT-1d.json` | `628f13a91102f480f82900bbe877ba6e0ffa7d4eac0dd7325a372b8d1bb80f0b` | matches |
| `XRPUSDT-1d.json` | `d66d4507acfe20e252ed32c4cb027f171d65208ed3518253c0c532b8da3e30c7` | matches |
| `ADAUSDT-1d.json` | `fbac1858c726ae93a799c963499a82a2fdf71af985980dc60ea04788b5ab6d70` | matches |
| `SOLUSDT-1d.json` | `d3f8d4c30767e83965e03caed933e03eec54ea4c27077a33666418aeb407eb1b` | matches |
| `DOGEUSDT-1d.json` | `eb0c79a1428e1dda674b35275e5c4c6a944fc7dc4f91401f051f476c7827fffd` | matches |
| `LTCUSDT-1d.json` | `b60fecfe0216719135d69d19193fb11509743085465c9b35c52273dbd29573d7` | matches |
| `TRXUSDT-1d.json` | `4e82a52547fe27579dc92cb4757d95f9d8578b221acb4c27ec143d4b7ae62865` | matches |
| `LINKUSDT-1d.json` | `05037278b4bc434441829c013c573456f476a1007e1370f4d2133a142fd381b7` | matches |
| `BCHUSDT-1d.json` | `32d2f5f011e3a60651430f772221c63990bc1ccacca8fa22266ae38a10d0a1bb` | matches |
| `XLMUSDT-1d.json` | `0441d231a9d5be35df20993275ebea3a535fe8b6b7a59bdd4209358e7f33664b` | matches |
| `ETCUSDT-1d.json` | `1d0965b1355d721a29e59c36361e675c0e223c3c0497537c787f50146261ac6a` | matches |
| `FILUSDT-1d.json` | `7a0c8b7b7a43b83c8a911c49bde68c69f101e90c87017066497d899ea75d8b4b` | matches |
| `AVAXUSDT-1d.json` | `2de95a287ee96af806cb86fb61899287819c3c9eff428241f03a1e80773286ea` | matches |
| `DOTUSDT-1d.json` | `9e8174aab98cd6c21cc145133f214c54da0ea897677946fa847cc9515772cce7` | matches |

### DAY001 event 10104

The first DAY001/BTC event is unified ledger `id=10104`, and is present in both the daily output and portfolio-candles input:

- `candidate_id=DAY001`, `entry=gate=BTC_SMA50`, side long, timeframe 1440 minutes.
- `decision_ms=entry_ms=1644278400000`; `exit_ms=1644624000000`; `hold_bars=4`.
- `entry_open=43839.99`; `exit_open=42373.73`; `base_net_return=-0.03634103917015674`.
- `exit_policy=signal_invalidation`; `exit_timestamp_convention=next_open`; `source=daily-explicit-v1`.

### Pinned source-candle fixture for Rust wiring

`src/rust/strategy/tests/fixtures/qepr_v1/day001_btc_sma50_event_10104.json` is a compact raw-candle slice from the verified BTC file, not synthetic values. It preserves exact source decimal strings for open, high, low, close, and volume, and records the raw file SHA-256 `22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b`, source implementation SHA-256 `c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050`, and daily event CSV SHA-256 `0d5091369adba58200a64894a64f95d43f951736afa375ee501b9f008e0bdd6b`.

The fixture selects raw source rows 1586–1640 inclusive (55 rows; `open_time_ms`, `open_price`, and `close_price`). Its source-aligned index origin is raw row 1155, from the manifest common-calendar start. It preserves the five completed signal values from raw rows 1635–1639 and the next-open row 1640:

- Entry signal uses row 1635, active `true`, SMA50 `42819.836999999956`; its completion/decision boundary is `1644278400000`, equal to row 1636’s open time. Row 1636 open is the source entry `43839.99000000`.
- Completed signal states at rows 1635–1639 are `true,true,true,true,false`. Row 1639 is the first invalidation (SMA50 `42400.91439999998`); its completion boundary is `1644624000000`, equal to row 1640’s open time. Row 1640 open is the source exit `42373.73000000` and entry-to-exit row distance is 4 bars.
- Exact bool/time/price/hold assertions and an SMA floating comparison epsilon of `1e-8` are recorded inside the fixture. Every OHLCV field is copied from the verified raw rows for `ConfiguredCandle` validation; none is inferred or synthesized.

For this sample and the other 41 admitted rows, the unified ledger preserves source event times/prices/horizon and base return; the scenario-specific `pnl` applies additional cost stress to notional. Daily source base net return already uses a 0.15% entry and exit fee factor. The selected cost-20 scenario adds 20 bps to that return per the unified simulator. The final candidate selector explicitly consumes this already-stressed ledger scenario, so do not apply another subtraction.

## Parity checks that remain separate

These are required checks, not passing results:

1. **SMA calculation:** with the pinned BTC daily closes, compare the source simple trailing 50-close value and its first valid/warmed index against the Rust indicator; then compare the boolean `close > SMA50` at each completed bar. Do not include the separately defined BTC-SMA200 trend in DAY001.
2. **Signal timestamp/no-lookahead:** the source tests the previous completed candle state at loop index `i-1`; that candle’s completion boundary is its open timestamp + one day, equal to `dates[i]`. The exported `decision_ms` and `entry_ms` are both `dates[i]`. Assert Rust uses only the completed previous candle and emits at that same boundary; do not mistake the previous candle’s open time for its decision time.
3. **Next-open entry:** on first inactive→active transition, compare source `entry_open=O[i]` with the next daily candle’s open at `entry_ms=dates[i]`.
4. **Signal invalidation exit:** compare first active→inactive completed mask transition; exit at that next daily open `O[i]`, with `exit_ms=dates[i]` and realized `hold_bars=i-e`. Include a still-active terminal signal as unresolved rather than fabricating an exit.
5. **Event and cost layers:** exact-match source event tuple against ledger admission separately from the P&L comparison. Verify base source return first, then apply 0/20/50 additive bps once at the unified portfolio layer; candidate selection must consume the existing cost-20 `pnl` without re-stressing.

The separate 51→42 admission reduction is expected portfolio policy, not a signal mismatch. A source/Rust event mismatch should only be concluded after the first four checks using the pinned raw inputs.

## Coverage requirements for the other 22 source-defined selected candidates

The rows below are **required source/data parity coverage**, not results. Each selected descriptor is joined to the ledger `hold_bars` values; non-daily values are stable research horizons, while daily values vary as realized signal-invalidation durations. A ledger value is evidence of research output, not independent proof that a Rust evaluator implements it. See the exact family source paths after the table.

| ID | Frozen label tuple and ledger horizon | Required candidate-specific coverage |
|---|---|---|
| DAY009 | daily-explicit-v1 | 1440m, long; `DONCHIAN55_BTC200_SMA50_EXIT` / `DONCHIAN55_BTC200_SMA50_EXIT`; `signal_invalidation` (next_open); ledger hold `[15, 82]` | Hashed 16-symbol daily calendar; compare formula/indicator values and previous-completed-bar signal → daily next-open entry/invalidation exit. DAY010 also pins complete universe and ranking tie-break. |
| DE001 | dynamic-exit-v1 | 1440m, long; `live_momentum_proxy` / `trend1d`; `trailing` (bar_end_conservative); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| MR026 | market-regime-v1 | 720m, short; `live_VWAP_proxy` / `range`; `fixed` (next_open); ledger hold `16` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MR011 | market-regime-v1 | 1440m, long; `regime_only` / `vol_expansion`; `fixed` (next_open); ledger hold `4` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MT007 | multitimeframe-v1 | 1440m, long; `live_VWAP_proxy` / `normal`; `fixed` (next_open); ledger hold `4` | Compare 15m-to-candidate timeframe aggregation, 200-bar warmup, named signal, trend/vol regime label, new-signal transition and fixed next-open horizon. |
| DE005 | dynamic-exit-v1 | 240m, short; `SMA50` / `trend1d`; `fixed16` (next_open); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| MR004 | market-regime-v1 | 120m, long; `range_reversal_proxy` / `vol_expansion`; `fixed` (next_open); ledger hold `16` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MT002 | multitimeframe-v1 | 240m, short; `range_reversal_proxy` / `normal`; `fixed` (next_open); ledger hold `16` | Compare 15m-to-candidate timeframe aggregation, 200-bar warmup, named signal, trend/vol regime label, new-signal transition and fixed next-open horizon. |
| DE008 | dynamic-exit-v1 | 720m, short; `SMA50` / `original`; `bracket` (bar_end_conservative); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| DAY010 | daily-explicit-v1 | 1440m, long; `RELATIVE90_TOP3` / `RELATIVE90_TOP3`; `signal_invalidation` (next_open); ledger hold `[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 15, 17, 20, 25, 32, 33, 36, 43, 64, 104, 109]` | Hashed 16-symbol daily calendar; compare formula/indicator values and previous-completed-bar signal → daily next-open entry/invalidation exit. DAY010 also pins complete universe and ranking tie-break. |
| DE017 | dynamic-exit-v1 | 720m, short; `live_momentum_proxy` / `trend1d`; `bracket` (bar_end_conservative); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| DE011 | dynamic-exit-v1 | 240m, long; `Donchian20_SMA200` / `original`; `fixed16` (next_open); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| MR010 | market-regime-v1 | 240m, long; `regime_transition` / `vol_expansion`; `fixed` (next_open); ledger hold `4` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MR012 | market-regime-v1 | 60m, short; `live_absorption_proxy` / `vol_contraction`; `fixed` (next_open); ledger hold `16` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MR001 | market-regime-v1 | 120m, long; `regime_only` / `efficient_trend`; `fixed` (next_open); ledger hold `16` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| DAY004 | daily-explicit-v1 | 1440m, long; `ETH_SMA50_BTC200` / `ETH_SMA50_BTC200`; `signal_invalidation` (next_open); ledger hold `[49, 50]` | Hashed 16-symbol daily calendar; compare formula/indicator values and previous-completed-bar signal → daily next-open entry/invalidation exit. DAY010 also pins complete universe and ranking tie-break. |
| MT006 | multitimeframe-v1 | 60m, long; `Donchian20_SMA200` / `normal`; `fixed` (next_open); ledger hold `16` | Compare 15m-to-candidate timeframe aggregation, 200-bar warmup, named signal, trend/vol regime label, new-signal transition and fixed next-open horizon. |
| MR003 | market-regime-v1 | 240m, long; `Donchian20` / `rotation_extreme`; `fixed` (next_open); ledger hold `4` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| DAY005 | daily-explicit-v1 | 1440m, long; `BNB_SMA100` / `BNB_SMA100`; `signal_invalidation` (next_open); ledger hold `[1, 2, 3, 4, 5, 11, 13, 15, 16, 26, 31, 36, 57, 84, 134]` | Hashed 16-symbol daily calendar; compare formula/indicator values and previous-completed-bar signal → daily next-open entry/invalidation exit. DAY010 also pins complete universe and ranking tie-break. |
| DE010 | dynamic-exit-v1 | 240m, long; `dual_SMA20_50` / `original`; `signal` (next_open); ledger hold `16` | Compare shared signal and higher-timeframe gate on contiguous aggregated bars, then candidate exit state; bracket/trailing require separate OHLC touch, gap, stop-first, and next-bar trailing checks. |
| MR021 | market-regime-v1 | 240m, long; `Donchian20` / `breadth_aligned`; `fixed` (next_open); ledger hold `16` | Compare signal and cross-sectional gate on same 15m inputs; assert 200 contiguous bars, five-warmed-asset minimum, candidate threshold/rank/breadth state, transition semantics, and fixed horizon. |
| MT001 | multitimeframe-v1 | 240m, long; `live_momentum_proxy` / `sideways`; `fixed` (next_open); ledger hold `16` | Compare 15m-to-candidate timeframe aggregation, 200-bar warmup, named signal, trend/vol regime label, new-signal transition and fixed next-open horizon. |

Shared authorities to pin for these 22: `portfolio_daily.py` (`SYMS`, simple SMA, rules, transitions and next-open event loop); `multitimeframe_research.py` (`aggregate`, `signals`, TFS and contiguous-bar handling); `dynamic_exit_research.py` (`aligned`, `replay`, ATR/stop/gap/trailing behavior); and `market_regime_research.py` (200-bar warmup, warmed-asset count, cross-sectional strengths, gates and transition/entry semantics). The exact paths are `/home/ronnie/qepr/tools/portfolio_daily.py`, `/home/ronnie/qepr/tools/multitimeframe_research.py`, `/home/ronnie/qepr/tools/dynamic_exit_research.py`, and `/home/ronnie/qepr/tools/market_regime_research.py`; frozen outputs are under `/mnt/t/Trading/Research/{portfolio-daily-v1,multitimeframe-v1,dynamic-exit-v1,market-regime-v1,portfolio-candles-v1,portfolio-unified-v1}`.

**Coverage status:** no same-input source-to-Rust parity result is claimed for any of the 22 rows. The daily manifest explicitly says `daily_reconciliation=not performed: explicit variants`; the evidence here reconciles emitted events to the unified ledger’s portfolio-admission stage only, not to production strategy behavior. The durable source outputs include exploratory opportunity/event summaries and family manifests; they do not contain Rust comparisons or full component trace fixtures. Candidate-specific market-data coverage must be pinned from the original family input hashes/source candle archive before tests. Dynamic/multitimeframe outputs are exploratory/descriptive; market-regime events are reconstructed research, not Rust parity. Raw source rule availability must not be converted to a “passed” parity status.

## Full DAY001 source-history evaluator regression (2026-12-21)

Added `qepr_day001_full_history_parity.rs` with compact expected output in `fixtures/qepr_v1/day001_btc_sma50_full_history_events.json`. The test includes the complete 2,207-candle BTC portion of the frozen common daily interval (2020-10-15 through 2026-10-30), verifies the repository BTC input SHA-256 before use, checks configured entry state against all 2,207 expected source SMA50 state bits at each completed-candle boundary, and checks source next-open/invalidation lifecycle for all 51 completed DAY001/BTC events including exact entry/exit times, prices, hold duration and round-trip net-return convention. The source CSV `decision_ms` is the entry signal boundary (`decision_ms = entry_ms`); the evaluator event's decision boundary is the exit boundary (`= exit_ms`). The regression asserts these meanings separately rather than comparing unlike timestamps. The full same-input Rust evaluator/event test passed 1/1 in `cargo test --manifest-path src/rust/strategy/Cargo.toml` on 2026-12-21. This is distinct from the 51→42 unified portfolio-admission reconciliation above, whose nine omissions are classified by source simulator same-symbol and capacity guards.

The 51 expected events were cross-checked against both frozen `portfolio-daily-v1/events.csv` and a clean run of `/home/ronnie/qepr/tools/portfolio_daily.py` into `/tmp/qepr-day001-source-replay`: 51/51 event tuples match exactly. The regenerated manifest's BTC daily input SHA-256 matches `22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b`. The source event fixture retains the source script hash `c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050` and frozen daily report hash `17f37f37a42dc59a5a62ebce18ea343023569398183eaa610b1184feb32b8acd`.
