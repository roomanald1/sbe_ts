# Insights

## Service contract

**Insights enriches live market observations into reusable, causally valid descriptions of market conditions.** Its output is market information, not a trading recommendation, a hypothetical trade, or an assessment of profitability.

This README defines the **required target boundary** of the Insights crate/service. The implementation notes below describe currently documented interfaces and behaviour; they do not exempt legacy code from this contract. Any change to a published interface requires an explicit compatibility review.

### Insights MUST

1. Consume market observations and derive reusable features from ticker, trade, order-book, price and candle inputs.
2. Publish versioned, timestamped, source-identifiable feature updates with explicit freshness and availability semantics.
3. Compute features using only observations available at or before the stated observation time. Preserve available source identity, ordering and lineage; do not invent authoritative identity.
4. Maintain bounded per-symbol rolling state, replay buffers, queues, batches and historical reads. Define capacity and backpressure behaviour rather than allowing unbounded growth.
5. Keep live feature generation operational independently of research sampling, persistence and downstream consumers.
6. Report missing, stale, incomplete, corrupt or out-of-order evidence explicitly; never silently substitute valid-looking values.
7. Provide diagnostics for feed coverage, feature availability, lag, resource pressure and persistence failures.
8. Persist derived records only where a concrete consumer and retention policy justify them. Avoid duplicating authoritative market history.
9. Preserve documented live publication, replay and recovery semantics unless a separately approved versioned change migrates consumers.

### Insights MUST NOT

1. Generate or evaluate missed trading opportunities, counterfactual trades, or hypothetical trading outcomes.
2. Track forward-looking signal profitability or maintain fixed-horizon outcome queues, including `PendingOutcome` or new `SignalOutcome` / `SignalEvaluation` production.
3. Calculate trade P&L, MAE/MFE, excursions, exit-policy effectiveness or trading-performance scores.
4. Produce strategy-specific entry/exit hypotheses, trading recommendations, position sizes, risk decisions or orders.
5. Own research-only setup candidate detectors merely because they use market features. **Descriptive** market-structure events are permitted; proposed trades are not.
6. Maintain unbounded or unjustified research, audit or historical signal stores, or duplicate price-history archives.
7. Make live feature delivery synchronously dependent on research, evaluation or downstream service availability.
8. Retain removed functionality as dormant feature flags, background workers or unused persistence paths.

**Boundary test:** “The price crossed the previous swing high” is an acceptable observation. “Open a long on this breakout” or “this rejected trade would have won” is not.

## Permitted enrichment

| Input | Reusable market enrichment |
| --- | --- |
| Tickers, prices and trades | Rolling returns, price changes and descriptive price response |
| Prices and candles | Realised volatility, descriptive momentum and price variation |
| Order books and quotes | Spread, depth, microprice, imbalance and liquidity changes |
| Executed trades | Buy/sell flow, volume, notional, pressure and absorption observations |
| Candle and price sequences | Swings, structural levels, breaks and descriptive structure events |
| Multiple symbols | Relative returns and cross-asset market context |
| Feed and source metadata | Freshness, gaps, coverage, provenance and input availability |

This table describes **allowed categories**, not a requirement to implement every indicator. Each retained feature must have a justified purpose, causal inputs, explicit missing-data behaviour and bounded computational cost.

## Live delivery contract

Insights currently consumes raw ticker, trade and order-book events from FeedHandlers. It computes rolling live features and publishes versioned `StrategyInsightUpdate` events on its RSocket stream at port `10004`.

- `strategy-signals:*` replays the latest bounded per-symbol updates and daily snapshot to new subscribers, then emits live updates.
- Each update carries an event ID and timestamp. Intraday updates include the derived feature snapshot and current book used for observations.
- Subscribers can reject stale updates and resubscribe after lag to receive the latest snapshots.
- The existing stream also carries daily candle snapshots and dated-carry candidates/settlements. **Their continued inclusion is a compatibility fact, not blanket approval of strategy-specific candidate generation.** Retain descriptive market facts; classify candidate, settlement and sizing semantics before changing their payloads.
- Insights currently reads AutoTrader configuration to prepare daily feature inputs and carry size limits. These are existing configuration reads, not outbound signal delivery. Retain only feature-relevant configuration; resolve strategy-specific sizing dependencies through an explicit compatibility change.

**Live feature production is unconditional.** Research sampling and persistence are independent and cannot disable it. There is no `INSIGHTS_RESEARCH_ONLY` mode or separate Live Signals producer.

### Interfaces

| Listener | Port | Purpose |
| --- | --- | --- |
| Market-event and strategy-update RSocket | `10004` | `signal-events:*`, `tickers:*`, `strategy-signals:*` |
| Internal RSocket | `10007` | Internal routes |
| Browser RSocket | `10011` | Browser-facing routes |
| Operations HTTP | `3004` | Health, metrics and documentation only |

Exchange and vendor API requests use HTTP. Existing route availability does not by itself justify keeping obsolete research or outcome APIs.

## State, capacity and recovery

The currently documented process-local limits are:

- Active per-symbol engines and latest signal replay map: **256 symbols by default**, with joint expiry after **60 seconds idle**.
- FeedHandlers currently selects the **top 100 spot instruments**.
- If the symbol cap is reached and all engines remain active, reject the incoming new symbol rather than evict active rolling state required for live features.

These limits describe existing behaviour, **not** a proven bound on total process memory. Every retained allocation path, queue, batch, decompression path and historical read must also be bounded. Restart, replay, identity and lag recovery must remain correct after simplification.

## Research features and storage

Insights may expose bounded `SignalResearchFeatures` containing reusable market descriptions. Historical reads must have scan, decompression, record-count and response-size limits, preferably with pagination.

Research history and dashboard calibration currently reside in SQLite. Stored records are not automatically part of the target service contract. Persisted feature data must have a named use, a justified reason it cannot be derived from existing observations, and an explicit retention policy. Historical production databases and legacy decoding must not be destructively changed as an incidental cleanup.

## Legacy functionality to remove or resolve

The following is **migration work**, not functionality approved for permanent retention:

| Current functionality | Required action |
| --- | --- |
| `PendingOutcome`, `track()` and 60/300/900/3,600-second evaluation | Remove from Insights after active dependencies are resolved |
| New kind-1 `SignalOutcome` and kind-2 `SignalEvaluation` writes | Stop; preserve historical reads only where still needed |
| Dashboard calibration based on signal outcomes | Retire or explicitly approve a compatible replacement before removing its source |
| `cross_asset_paper_test` evaluation reads | Resolve or retire the dependency |
| News-attribution pending state (currently capped at 8,192 with 60-second expiry) and accuracy-derived weighting | Check impact on live output before removal |
| Research-only sweep/reclaim, compression-breakout and impulse/pullback trade candidates | Remove candidate production; preserve reusable descriptive structure features |
| `setup_candidates` in research contracts | Check internal and external compatibility before removal |
| Dashboard calibration cache (currently up to 1,000 snapshots / 5,000 outcomes for 15 seconds) | Remove when outcome-based calibration is retired |
| Dated-carry candidates/settlements and configuration-derived size limits | Verify which fields are descriptive market facts versus trade decisions before changing |
| Redundant research snapshots, book snapshots and feature writes | Confirm consumers and retention before removing |

Do not describe a legacy path as removed until the implementation and consumer checks demonstrate that it is gone. No dormant “disabled” replacement should remain.

## Change acceptance criteria

Every new or retained Insights capability must answer:

1. **Market meaning:** Is the output a reusable description of the market, rather than a trade hypothesis or outcome?
2. **Causality:** Could it be computed at its declared observation time, using identifiable evidence?
3. **Need:** What concrete use justifies computation or persistence here?
4. **Bounds:** What caps its memory, CPU, queue, storage and historical-read costs?
5. **Data quality:** How are gaps, stale inputs, incomplete coverage and invalid observations represented?
6. **Compatibility:** Are the versioned live stream, event IDs, freshness, replay and recovery preserved?
7. **Isolation:** Can live publication continue if research or persistence is unavailable?

Simplification is accepted only when obsolete outcome and setup-candidate production is removed with its consumers accounted for; retained feature values and live delivery remain compatible; targeted tests and integration checks pass; and representative-load resource behaviour is measured. An earlier memory failure is not considered resolved without a new representative-load test.

Production deployment and destructive database changes require separate approval.

**Guiding rule: Insights describes the market. It does not decide or evaluate trades.**
