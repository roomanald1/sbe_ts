# Trading System Improvement Plan — Progress

## Active plan

- Governing scope: [V36_MACRO.md](./research/V36_MACRO.md), revision 3.
- Baseline ledger: [V36_BASELINE.md](./research/V36_BASELINE.md).
- WP0 evidence and source feasibility: [V36_WP0_FEASIBILITY.md](./research/V36_WP0_FEASIBILITY.md).
- Wave 1 shared contract: [V36_WAVE1_CONTRACTS.md](./research/V36_WAVE1_CONTRACTS.md).
- Executable task ownership and acceptance detail live in Beads epic `sbe_ts-oh8l`; this file records only milestone state.

## Milestones

| Milestone | Status | Evidence / next gate |
|---|---|---|
| Wave 0 — capability and source feasibility | **Complete for existing-data-only Wave 1** | Repository ownership/reuse map and official candidate-source matrix are recorded in `research/V36_WP0_FEASIBILITY.md`. External source rights and running passive-collector state remain explicitly unverified and deferred. No provider or collector was started. |
| Wave 1 — existing-data foundation | **Implementation slice complete; empirical and runtime integration gates remain** | WP2 envelope/WP21 bounded cache, WP5/6 daily candle lineage and memoized existing-strategy snapshot, and WP8 current OKX source provenance are implemented. Insights library suite: 188 passed; FeedHandlers candle suite: 12 passed; 2 focused daily snapshot tests and 4 OKX source parsing tests passed. WP5/6 is not yet a common Strategy/Scout/Learning replay API; no strategy performance claim is made. WP7 breadth and historical/revision-complete WP8 derivatives remain source-gated. |
| Wave 2 — macro foundation | **Not started / source-gated** | FRED/ALFRED is the leading US point-in-time candidate; actual series rights, calendars, forecast/consensus availability and source adapters remain unapproved. No paid calendar/provider access. |
| Waves 3–6 — research, strategy, risk, UI and integration | **Not started** | Provisional per V36 gates; do not create implementation checklists before Wave 1 evidence and review. |

## Explicit baseline and scope status

The operator directed this work to prioritize v36 and ignore v35 execution. V35 acceptance, runtime benchmark, risk/configuration snapshot, financial reconciliation acceptance and Learning/promotion baseline are **unverified**; none are represented as passing. Do not compare v36 results to guessed values. No live activation, runtime database mutation, deployment, trading-setting change, paid source, or passive collection is authorized by this progress record.

## Current critical path

1. Preserve the current implementation boundary: daily signal formulas are memoized in one per-calculation snapshot and use closed candle history; they are not yet wired as a common replay/runtime consumer API.
2. Do not implement WP7 breadth until a survivorship-safe, versioned historical universe and denominator are available. The implemented WP8 slice preserves OKX source-return/update times, local availability, units and funding forecast/settlement state in the existing sampled records. Do not claim revision-complete historical positioning, liquidation coverage or strategy readiness until those sources and replay fixtures are verified.
3. Wave 1 implementation review is complete for this existing-data-only slice. Wave 2 and later work remains source/evidence gated: no economic-calendar source or consensus/revision history is currently approved or verified, and no external provider or passive collector is authorized.

## Validation snapshot

- `cargo test --manifest-path src/rust/insights/Cargo.toml --lib`: 186 passed.
- `cargo test --manifest-path src/rust/feed_handlers/Cargo.toml binance_daily_candles::tests --lib`: 12 passed.
- Two focused Insights binary tests for daily snapshot formulas/memoization and as-of/provenance behavior: passed.
- Full Insights binary suite: 69 passed, 2 failed in existing signal-ingestion fixtures because Learning/Scouts are disabled in the environment; these are not treated as passing or silently excluded.
- Quick preparation remains `REVIEW_REQUIRED` with acceptance `NOT_EVALUATED`; see the evidence and limitations in [V36_BASELINE.md](./research/V36_BASELINE.md). V35 remains unverified, not passed.
