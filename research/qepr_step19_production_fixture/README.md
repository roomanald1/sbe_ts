# QEPR Step 19 production-input fixture

This standalone research fixture drives deterministic, synthetic raw trades
through `insights::signals::SignalEngine::on_trade`, then compares the projected
reversal/continuation results with the same trade-derived closed OHLCV bars
fed directly to `MarketStructureModel::update`.

Run with at most four Cargo build jobs:

```sh
CARGO_BUILD_JOBS=4 cargo run --manifest-path research/qepr_step19_production_fixture/Cargo.toml --target-dir /tmp/qepr-step19-fixture-target --release
```

The comparison covers production ingestion equivalence only for this synthetic
input and the matched closed-bar adapter. Fixture trade IDs are synthetic and
do not establish producer-native lineage. It does not compare against archived
historical OHLCV replay output, prove historical production parity, or qualify
any strategy. Historical Step 19 evidence remains an approximation unless
source-producer records/configuration can be matched independently.
