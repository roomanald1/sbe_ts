# MR003 bounded source-event fixture

`qepr_mr003_parity.rs` pins market-regime event 1194 for ADAUSDT 4h long. The fixture aggregates 16 aligned 15-minute OHLCV rows into each 4-hour candle and includes 201 warm-up bars, the signal, the fixed-four holding interval, and the next-open price. It pins the market-regime and multitimeframe source hashes, all ten source candle hashes, the selected-portfolio hash, and unified-ledger hash.

The test checks the completed-candle boundary, Donchian20 breakout edge, synchronized 201-bar universe eligibility, finite BTC trend, strict-greater relative-strength count (ties share rank), and next-open fixed-four exit timing. It is focused source-event evidence only. It does not establish full-history parity, portfolio-event reconciliation, execution/risk readiness, or paper-execution readiness.
