# DE001 focused source-event fixture

`src/rust/strategy/tests/qepr_de001_parity.rs` pins DOGEUSDT source opportunity
6766 from the unified research ledger and replays its source-defined daily
entry and ATR trail through the canonical DE001 evaluator configuration.

## Provenance and timing

- Research rule authorities: `dynamic_exit_research.py` and its imported
  `multitimeframe_research.py` signal implementation.
- Exact input: `/home/ronnie/qepr/market_data/DOGEUSDT/candles_15m.csv`, SHA-256
  `e2f6a580d4ec279918391b680348aba3306f51af12f9cff20d089d000ab6dd1d`.
- The fixture stores 217 complete daily OHLCV bars derived with the source
  `aggregate(raw, 96)` rule: only complete UTC-aligned groups of 96 15-minute
  rows are retained; open/high/low/close/volume are first/max/min/last/sum.
- Unified ledger cost-0 row id `6766` is a research event, not proof of a
  portfolio-admitted trade. Its `decision_ms` equals `entry_ms` at the
  next-open boundary; the reconstructed source condition is on the prior
  completed candle (aggregate index 1095).
- Source signal closes at `1658620800000`; entry is the following daily open
  at the same timestamp for `0.06802`. The trailing exit trigger is the low of
  the next completed daily candle; trigger timestamp `1658793600000` and
  conservative stop fill `0.06360285714285714` match the ledger exit fields.

## What the fixture establishes

It independently pins the source momentum-20, one-bar return, one-bar return
acceleration, and SMA50 values; checks the completed-candle boundary before
and at the signal close; and exercises the evaluator's signal-candle ATR14
fallback, initial stop, and close-updated trailing-stop semantics.

This is one focused source-event fixture. It is **not** full-history parity,
portfolio-event reconciliation, paper-execution readiness, or an assertion
that ledger event 6766 was admitted by the selected portfolio allocator.
