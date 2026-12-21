# MT006 bounded source parity fixture

`src/rust/strategy/tests/fixtures/qepr_v1/mt006_xrpusdt_1h_event_8007.json` pins the first MT006 XRPUSDT 1-hour opportunity. The 872 exact 15-minute source rows (CSV data indexes 108229–109100) aggregate to 218 contiguous hourly bars using `multitimeframe_research.py`'s four-row, bucket-aligned completeness rule. Source candle SHA-256 is `cf7d45a674fb060ccb732c4241af5e87dabbeca937e79b6484af4cd36a4534a5`; the research script hash is `0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4`.

The completed signal bar closes at `1641996000000`: close `0.7884` exceeds the previous-20-bar high `0.78` and SMA200 `0.7698519999999999`; the source normal-volatility ratio is `0.7652946126341874`. The next hourly open is the source entry at `0.7884`. After 16 completed holding bars, the close-boundary trigger is distinct from the research next-open fill at `1642053600000`, price `0.793`.

The source opportunity is present in `portfolio-expanded-v1/events.csv`, and the same event appears as unified reference ledger id `8007` for `family=all,cost_bps=20`. MT006 is selected as a candidate with 93 trades, but the frozen selection outputs do not contain event-level admission statuses. Therefore the fixture makes no paper/live admission claim; it tests bounded source-rule/timing parity only, not full-history, capital-constrained portfolio, or execution parity.

The dedicated Rust test exercises re-aggregation, completed-candle no-lookahead, the Donchian20/SMA200 entry plus normal volatility band, and the fixed-16 close trigger versus next-open research fill. Fixture/source calculations were independently checked against the pinned files; the Rust test has not been run in this workstream because the coordinator owns the Cargo build slot.
