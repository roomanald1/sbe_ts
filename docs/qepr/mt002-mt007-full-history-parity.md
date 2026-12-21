# MT002 / MT007 full-history parity evidence

## Provenance and source inputs

The source loop is `/home/ronnie/qepr/tools/multitimeframe_research.py` (SHA-256 `0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4`). The test fixtures pin source-generated aggregate candles and states, with the raw source path/hash, scenario manifest, scenarios export, frozen selection and unified ledger hashes retained in each fixture.

| Candidate | Source input | Timeframe | Source opportunities | Exact cost-20 ledger joins | Fixture SHA-256 |
|---|---|---:|---:|---:|---|
| MT002 | AVAXUSDT 15m, `904e22c3f8cf621ba11cf7307348b6ad2e5a57f429020b877e0b6702ff011456` | 4h | 143 | 25 / 25 | `f9757dd09b659df8ad5ea0b911a2df28cfd82f060ebf7107c87d6b0cf8962da0` |
| MT007 | ADAUSDT 15m, `c5b050a7613e5607960fa379259582b82f5436ba8c6a44961916db08df3eda71` | 1d | 123 | 66 / 66 | `7658643d9a258865e92f23063d169dbdd3bf50edbf40f5d50e5a38b07d3f8806` |

## Rust parity and reconciliation

`src/rust/strategy/tests/qepr_mt_full_history_parity.rs` replays every supported source state against the canonical configuration, compares source entry transitions and volatility regimes, checks complete source opportunity sets, completed-candle/next-open timing, fixed-horizon trigger and fill prices, source cost/funding/net-return conventions, and all available exact ledger joins. The coordinator ran `cargo test --test qepr_mt_full_history_parity`; the test passed. The source-only opportunities absent from the unified ledger are later portfolio simulation/admission-stage differences, not Rust source-event mismatches.

The original multi-timeframe research manifest explicitly characterises these as exploratory signal variants with approximate costs, overlapping opportunities and no full portfolio/bracket replay. Same-input source/Rust parity therefore verifies the frozen research rule and its configured evaluator; it does not establish live execution semantics, exchange account capability, portfolio admission for absent ledger rows, or paper readiness. Both candidates remain disabled.
