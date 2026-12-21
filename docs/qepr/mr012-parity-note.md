# MR012 focused event evidence

The deterministic fixture `mr012_sol_1h_event_0.json` pins unified reference-ledger event 0 for MR012 and an exact 10-symbol, synchronized 1-hour window derived from the frozen 15-minute source files. The Rust test checks the SOL bearish absorption proxy, strict return-volatility contraction, source transition boundary, cross-sectional warmup/eligibility, next-open entry, and the fixed-16 next-open exit. The fixture records the SHA-256 for each source candle file, the research scripts, frozen selected portfolio, and unified reference ledger.

This is a focused source-event fixture, not full-history parity. The CSV row is a unified research reference event, not proof of a portfolio-admitted trade or Paper Exchange fill. It does not establish same-input parity for all MR012 events, portfolio overlap/admission reconciliation, production microstructure behavior, or execution/risk readiness. MR012 remains disabled.
