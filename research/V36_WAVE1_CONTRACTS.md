# V36 Wave 1 — Shared Evidence and Snapshot Contract

Status: coordinator-approved Wave 1 v1 contract baseline, 2026-12-18, derived from [V36_MACRO.md](./V36_MACRO.md) revision 3 and the completed repository/source audit. The operator directed v36 implementation and existing-data-only work. The first implementation slice is the typed serialized contract and deterministic validation; persistence, live fan-out, providers and runtime activation are separate gated slices. V35 baseline fields remain unverified; see [V36_BASELINE.md](./V36_BASELINE.md).

## Ownership

| Concern | Single logical owner | Consumer rule |
|---|---|---|
| Raw exchange/economic observations | FeedHandlers or an explicitly approved domain adapter | Preserve original source identity, source timestamp and ingestion timestamp; never silently overwrite a revision. |
| Canonical feature calculation, warm-up, cache and regime snapshot | Insights | One calculation per canonical key; no Strategy/Scout/Learning/UI-local indicator implementation. |
| Strategy decisions | Strategy | Read immutable, versioned snapshot with explicit as-of/freshness/quality; abstain or use an already validated fallback if required input is unavailable. |
| Scout and Learning replay | Strategy Scouts and Learning using the Insights definitions and historical as-of interface | Separate replay namespace from live; do not use revised/future-confirmed values before availability. |
| Execution/reservation, orders/positions and settlement evidence | AutoTrader, Position Management and Paper Exchange respectively | No market feature or research widget may bypass existing execution and financial owners. |
| UI and metrics | React Model.ts/Grafana projections | Source-backed projection only; no indicator calculations or invented completeness. |

## Domain-neutral evidence envelope (v1)

Required identity and provenance:

- `schema_version`, `observation_id`, `feature_id`, `feature_version`, `calculation_version`.
- `payload_version` and a bounded typed/versioned payload value/reference.
- `scope` (`global`, `universe`, `symbol`, or approved venue/instrument scope), optional `symbol`/`group_id`, `venue`, `horizon`, and versioned `universe_id` when applicable.
- `source_id`, `source_version`, immutable `source_record_identity`, optional `revision_of`/`revision_sequence`.
- `observed_at`, `first_observed_at`, `ingested_at`, `available_at`, `as_of`; each timestamp carries an explicit basis/status (`observed`, `estimated`, or `unavailable`) and clock uncertainty where known.
- Typed payload reference/value with units; do not make domain-specific fields such as consensus, event group or chain method common mandatory columns.
- `freshness`, `quality`, `coverage`, and explicit state (`warming_up`, `available`, `developing_only`, `stale`, `gap`, `out_of_order`, `restarted`, `missing_required_data`, `unavailable`, `conflicting`). Zero is a valid measured value and is never a substitute for an unavailable state.

Availability is the earliest time the consuming decision path could legally know the value, not observation-period end or a later corrected value. If first-observed or availability time is unknown, it must remain unavailable or conservatively estimated and tagged; replay must not relabel it as observed.

Wire compatibility: the envelope has an explicit schema version and a separately versioned payload. Unknown additive payload fields may be ignored by older readers only when the envelope schema remains compatible; unknown schema major versions, invalid required identity, or malformed temporal provenance fail closed. A correction/revision is a new observation with a stable lineage link, never an in-place historical rewrite. A measured numeric zero remains `available`; absent/unavailable is represented by state, not by zero or an empty string.

## Canonical cache key and revision rules

`(feature_id, feature_version, calculation_version, scope, symbol/group, venue, horizon, universe_version, as_of_source_identity)`.

- Global computations are shared once; symbols and horizons may reuse upstream candle history and intermediates.
- Revisions invalidate dependent *current* snapshots and create a new revision/generation; historical as-of results remain immutable.
- A stale/gapped/restarted cache cannot serve as complete. Rebuild from an authoritative snapshot/checkpoint or report unavailable.
- Capacity and byte budgets are mandatory, but numerical caps must be verified against each owner’s existing configured limits before code lands; do not invent larger capacities to meet tests.

## Snapshot/delta transport semantics

1. `acquire(key, consumer_id)` returns an initial full snapshot, generation, sequence, `as_of`, freshness and quality. Reference counts are per independent consumer instance.
2. Subsequent deltas are monotonically sequenced within one generation. Consumer discards older generation/sequence and deduplicates identical observation/revision IDs.
3. A revision publishes a new observation version and invalidation/replacement for dependent current outputs; it does not rewrite prior replay evidence.
4. Queue overflow, gap, reconnect, generation change, or retention miss sets explicit incomplete status and triggers a bounded full resnapshot. No consumer assumes a missed delta means zero change.
5. `release(key, consumer_id)` is idempotent. Last release cancels unnecessary work; one consumer’s cancellation cannot stop another consumer's subscription.
6. Replay uses a namespaced as-of cursor and deterministic ordering. Live snapshots are never injected into historical replay; replay artifacts never populate live caches.
7. A snapshot is consumable only when its completeness is `complete` and the snapshot `as_of` upper bound is not after the decision time; partial rows may remain available to diagnostics but not as a complete feature set.

### Existing transport constraints found during implementation review

- FeedHandlers book/trade RSocket streams currently continue after `broadcast::Lagged`; that pattern is not safe as v36 feature evidence unless the gap is separately propagated and the consumer resnapshots.
- The existing Insights browser RSocket stream exposes a news snapshot and a 15-second UI snapshot. It is not yet a general feature-delta API. Extend the existing owner/fan-out surface if appropriate; do not present this UI cache as the canonical feature cache or add a parallel transport service.
- The current Insights UI snapshot cache is only a presentation cache; it is not an as-of feature store.

## Wave 1 required contract fixtures

- As-of lookup never exposes a later availability time; provisional candle cannot satisfy a closed-bar feature.
- Duplicate event is idempotent; source revision creates a new version and invalidates dependent current state without rewriting previous as-of output.
- Out-of-order generation/sequence is rejected; gap/reconnect produces explicit incomplete state and a fresh snapshot.
- Restart recovery preserves IDs and generation boundary; missing checkpoint/warm-up is explicit.
- Two independent widget/strategy consumers acquire/release safely; one cancellation does not cancel the other; last release stops work.
- Missing, zero, stale, estimated, provisional, conflicting and unsupported values remain distinct.
- Bounded history/cache/subscription/queue behavior under representative number of symbols, horizons and consumers; measure hit rate, duplicate calculation, warm-up, queue depth, memory and latency.
- Historical universe identity and revision/leakage fixtures before any breadth/relative-strength result is called complete.

## Acceptance and limits

The contract owner is the coordinator for this first slice; source owners review compatibility before their adapters integrate. Exact transport route and numeric cache budgets remain separate design items and must reuse verified owner caps; they are not silently fixed by the type module. Keep provider integration out of Wave 1. Stop and defer any feature without an authoritative timestamp/revision contract, deterministic as-of fixture, bounded input/cache, or protective/execution non-regression evidence.

### Implemented existing-data slices (2026-12-18)

- WP5/6: the existing daily-strategy path now uses a memoized versioned calculation snapshot for its selected SMA, close-to-lookback momentum/relative-strength and realized-volatility calculations. FeedHandlers daily candles carry process-epoch row identities and revision links when observed content changes; Insights uses the local fetch time as availability. This is not yet a cross-crate Strategy/Scout/Learning replay API, and historical rows fetched after an as-of cutoff remain ineligible.
- WP8 current snapshot: existing OKX records preserve local polling/availability time separately from endpoint timestamps for funding, OI, mark and index. `fundingRate` is explicitly represented as predicted; `settFundingRate` carries `settState` and `fundingTime`; OI contract and underlying-currency units are explicit. The existing cadence and source set are unchanged. New persisted rows use a tagged schema while the prior bincode row layout remains readable; legacy rows have no invented source timestamps.
- Limits: current sampled derivatives are not revision-complete, do not provide liquidation history, and are not activated in Strategy. Options summaries retain only local retrieval availability. Breadth is still blocked on a point-in-time universe and denominator. No v35 acceptance, strategy edge, or production readiness is implied.
