# MT007 source-event parity fixture

`src/rust/strategy/tests/qepr_mt007_parity.rs` exercises one selected MT007
source event (unified reference event 5025) using canonical configuration
`src/rust/strategy/tests/fixtures/qepr_v1/configurations/mt007.json`.

## Provenance

- Source candles: `/home/ronnie/qepr/market_data/ADAUSDT/candles_15m.csv`,
  SHA-256 `c5b050a7613e5607960fa379259582b82f5436ba8c6a44961916db08df3eda71`.
- Research source: `/home/ronnie/qepr/tools/multitimeframe_research.py`,
  SHA-256 `0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4`.
- Source bars are grouped into complete, UTC-aligned 96-candle daily buckets;
  gaps and incomplete buckets are excluded by the research aggregation rule.
- The pinned reference event is `candidate_id=MT007`, `family=all`,
  `cost_bps=0`, ledger id 5025, decision/entry time 1661644800000,
  exit time 1661990400000, fixed four-bar hold, next-open execution.

## Assertions

The test parses the canonical MT007 config and evaluates the actual configured
components over the source-derived daily bars. It checks the selected candle's
rolling 20-bar volume-weighted typical-price VWAP, bullish-candle predicate,
20/100 return-volatility ratio and regime bounds. It checks that the entry is
ineligible immediately before the completed-candle boundary and eligible at
the boundary, then checks four held bars and next-open exit timing.

This is a focused source-event fixture, **not** full-history same-input parity,
portfolio-event reconciliation or paper-execution readiness. It does not
conflate the 66 selected-portfolio candidate trades with the 393 duplicated
MT007 rows in the unified reference ledger: the latter includes the candidate
across `family` and cost-scenario rows. The test pins only the exact
`family=all`, zero-cost event 5025.
