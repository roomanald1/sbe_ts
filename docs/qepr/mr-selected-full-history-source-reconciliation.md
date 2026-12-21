# Selected MR candidates: full-history source-to-ledger reconciliation

## Provenance and replay scope

The authoritative research implementation is `/home/ronnie/qepr/tools/market_regime_research.py` (SHA-256 `baa4254940a6ef62fd562585799546cb40e6cafc4275e780fcbad580c35cdc42`), with signal/rolling helpers imported from `/home/ronnie/qepr/tools/multitimeframe_research.py` (SHA-256 `0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4`). The original source report has aggregate scenario results rather than event-level exports, so candidate opportunity rows below come from replaying the original event loop, not copying a research event file. The replay used the frozen candidate definitions/parameters and the full hashed 15-minute candle inputs in the research manifests. Its event economics retained the source formula, including short funding `0.0005 * hold * (tf_minutes / 15) / 96`.

The reconciliation key is `(candidate_id, symbol, decision_ms, entry_ms, exit_ms, entry_open, exit_open, base_net_return)`. Counts compare each replayed candidate opportunity set to the same-candidate `family=all,cost_bps=20` unified-ledger rows. A row match establishes exact membership and event-value agreement; absence from the ledger means the research opportunity did not survive to that ledger stage and is not evidence of evaluator mismatch.

| Candidate | Replayed source opportunities | Exact ledger rows | Source rows absent from ledger | Ledger-only rows |
|---|---:|---:|---:|---:|
| MR001 | 1,102 | 53 / 53 | 1,049 | 0 |
| MR003 | 171 | 31 / 31 | 140 | 0 |
| MR004 | 112 | 24 / 24 | 88 | 0 |
| MR010 | 263 | 85 / 85 | 178 | 0 |
| MR011 | 235 | 35 / 35 | 200 | 0 |
| MR012 | 130 | 60 / 60 | 70 | 0 |
| MR021 | 211 | 2 / 2 | 209 | 0 |
| MR026 | 161 | 36 / 36 | 125 | 0 |

This is full-history source-loop and ledger-stage reconciliation, not same-input Rust evaluator parity, portfolio-admission proof, or paper execution validation. The original research archive does not provide a frozen per-event MR export against which to independently verify every replayed source row. No candidate selection or source outputs were modified.

## Full-history Strategy parity harness

The additive regression `src/rust/strategy/tests/qepr_mr_selected_full_history_parity.rs` reloads the original 15-minute CSV inputs, verifies all ten SHA-256 hashes from the fixture, reproduces `aggregate` complete-bucket OHLCV at 60m/120m/240m/720m/1440m, and compares candidate entry, regime, and eligibility states at each completed-candle boundary. It also maps source eligibility bits back to every fixed-horizon source event, validates the Strategy fixed-holding exit boundary, next-open entry/exit prices, the 22bp round-trip fee, and short funding formula, and checks the frozen source-to-ledger join counts above.

The source data are stored outside this repository at `/home/ronnie/qepr/market_data`; the test accepts `QEPR_MARKET_DATA` to locate the immutable source copy. The fixture pins each original CSV's content hash, so a missing or changed dataset fails closed rather than silently changing parity inputs.

An initial target run exposed a precise MR003 source-universe issue at `2019-01-03 12:00 UTC`: ADA had 201 4h candles, but AVAX, DOGE, LINK, and SOL had no 4h candles yet (only six of ten configured symbols had 21 score bars). The source builds a cross-sectional strength matrix with NaN for unavailable symbols and counts only available strict outperformers; its shared eligibility gate requires at least five warmed assets plus BTC. The previous Rust `FewerThanOutperformers` behavior instead failed if any configured reference was unavailable or unaligned. The original source loop emitted 37 MR003 opportunities/events from `2019-01-06 04:00 UTC` through `2020-09-25 04:00 UTC`, before all ten ranking inputs aligned. The fixture pins a full-history rank-coverage bitset (13,599 of 17,565 ADA bars had every rank input available) and the exact 37 affected rows.

The coordinator added source-proven `allow_partial_universe=true` only to MR003's two relative-strength ranking nodes, preserving fail-closed behavior by default elsewhere. That exposed a second ranking-state mismatch at decision boundary `1602288000000`: source had nine warmed assets, ADA's 90-bar score was `+0.0592972182`, and only LINK (`+0.1232010891`) strictly outranked ADA, so the source fewer-than-two gate was true. Rust also counted AVAX (`+0.1321875833`) after only 105 4-hour bars, even though source `warm` requires index >= 200 and continuity from `i-200`; this produced two outrankers and a false regime. The coordinator added source-proven `rank_minimum_warmup_bars=201` to MR003 ranking nodes, so partial ranking now excludes peers until the same contiguous 201-bar source warmup. These two exact source contracts jointly cover both early missing peers and present-but-not-yet-warmed peers. The test compares the full history without skipping the 37 early events; the coordinator's targeted rerun is pending, so full MR parity acceptance remains unverified until its result.

A subsequent MR004 mismatch at `1602057600000` isolates a different primary-symbol warmup issue. At the 2020-10-07 06:00 UTC AVAX 2-hour source candle, AVAX had only 179 bars and therefore failed the source's 201-bar contiguous `warm` mask. BTC was warmed and nine universe assets were warmed, so the source eligibility gate (`warm[AVAX] && finite(BTC trend) && count >= 5`) was false. The volatility term itself passed: source `vol20=0.01737629435`, `baseline100=0.01364777871`, ratio `1.27319578693 > 1.25`. Rust regime evaluated true because MR004's configured `minimumWarmupBars=120` admitted the AVAX series and synchronized-universe eligibility only required at least five warmed assets plus BTC; it did not require the primary AVAX series itself to have 201 contiguous bars. Exact source parity therefore requires a source-proven primary-symbol warmup condition in addition to cross-sectional warmed-universe eligibility. Coordinator is reviewing the smallest reusable contract; no evaluator or candidate configuration was changed by the parity agent. Full MR parity remains pending this and any subsequent exact mismatches.
