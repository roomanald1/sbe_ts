# MT001 / MT006 full-history source and portfolio reconciliation

This is full-history source-event reconciliation, distinct from the bounded Rust event fixtures. It does not claim that the portfolio ledger admits every research signal.

## Inputs and reproduction

The replay uses the exact 15-minute candle files consumed by `multitimeframe_research.py`, its own `aggregate`, `signals`, `roll`, and `lag` functions, and the source loop's segment, warmup, year-boundary, and next-open rules. Replay scope is the selected candidate's symbol, timeframe, entry label, direction, hold, and regime from the frozen selected portfolio.

| Input | SHA-256 |
|---|---|
| `multitimeframe_research.py` | `0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4` |
| LINKUSDT 15m candles | `90145f79b152b8d666211e706ccc69d59b40850c903df0c9759d9fc98b0642cf` |
| XRPUSDT 15m candles | `cf7d45a674fb060ccb732c4241af5e87dabbeca937e79b6484af4cd36a4534a5` |
| unified `reference_trades.csv` | `d44b363e4c1583d88100fbecc992eaaf17b15de4ae5127e9d33d734e3a79fdc6` |

For each source event, signal is evaluated at source bar `i`; entry is `open[i+1]`; fixed exit is `open[i+1+hold]`. Candidate source events exclude warmup/gap breaks and cross-year outcomes exactly as the research script does. `decision_ms` in the unified ledger is the signal-close boundary (`open_time[i+1]`), which equals `entry_ms`; it is not the source signal bar's open timestamp.

## Results (cost=0 identity rows)

| Candidate | Raw source events | `no_qepr` admitted (exact matches) | `all` admitted (exact matches) | Mismatches |
|---|---:|---:|---:|---:|
| MT001 | 119 | 34 / 34 | 32 / 32 | 0 |
| MT006 | 695 | 104 / 104 | 93 / 93 | 0 |

For both portfolio stages, every ledger row matched the corresponding raw source event on the decision boundary, entry timestamp/open, exit timestamp/open, and source net-return convention. The 87 MT001 and 602 MT006 raw events absent from the `all` rows are portfolio-stage exclusions (admission, overlap/capacity, or selection), not signal mismatches. The `no_qepr`/`all` stage counts must not be substituted for raw source counts. Cost-stress rows at 20/50 bps repeat candidate event identities with altered stress returns and are not additional signals.

Both candidates are long. Their source net return is gross price return less the source's 22-bps round-trip cost. This convention is distinct from platform Paper Exchange fee accounting.

## Rust regression evidence and limitations

- [qepr_mt006_parity.rs](../../src/rust/strategy/tests/qepr_mt006_parity.rs) and its event-8007 fixture test source aggregation, no-lookahead, Donchian/SMA/normal-volatility evaluation, fixed-16 exit timing, and the distinct trigger/fill concepts on a bounded window.
- [qepr_mt001_parity.rs](../../src/rust/strategy/tests/qepr_mt001_parity.rs) and its event-7796 fixture independently aggregate the pinned LINK 15m source rows and exercise the canonical MT001 rising momentum/acceleration/return entry, sideways SMA200 gate, and fixed-16 exit at the exact source event.
- The full-history counts above come from a same-input source-loop replay, while the Rust tests are bounded source-event fixtures. The counts do not represent full-history Rust execution parity.
- These results do not establish execution-contract completeness or paper readiness. Both candidates remain disabled, and no research-derived capital allocation is implied.
