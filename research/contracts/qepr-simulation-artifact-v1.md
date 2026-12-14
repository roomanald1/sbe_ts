# QEPR simulation artifact contract v1

Status: frozen for the representative compatibility handshake; no broad-shard publication is accepted by this document alone.

Owner: Agent 1 (simulation production). Consumer acceptance: Agent 2 (downstream research). This is a research-only contract. It does not establish production detector parity, operational readiness, profitable evidence, or permission to publish a Learning policy.

## 1. Artifact envelope and versioning

Each run publishes an immutable `run_manifest.json` using `qepr.simulation-run.v1`, a complete trial census using `qepr.trial.v1`, outcome/trade rows using `qepr.trade.v1`, and (when portfolio capital is simulated) marked positions and daily portfolio marks using `qepr.position.v1` and `qepr.daily-mark.v1`. Representative files may use JSONL; large shards should use a deterministic columnar format (Parquet or Arrow IPC) with schema metadata and compressed row groups. Format choice is frozen per run; no silent CSV/JSON type coercion.

Every manifest records artifact schema versions, producer name/version, source revision and dirty-tree state, UTC creation time, canonical serialization/hash algorithm, storage format, row counts, byte counts, SHA-256 per file, parent/dependency artifact IDs and hashes, and coverage bounds. Writers publish to a unique staging directory, fsync data and manifest, validate schema/counts/hashes/foreign keys, then atomically rename to the immutable final shard path. A checkpoint identifies exact completed shard IDs and input/config hashes; resume may skip only shards whose full identity and output hashes validate. Failed or corrupt staging data is quarantined, never treated as a completed shard.

Backward-compatible additions require an incremented minor schema version and documented defaults. Any change to identity semantics, units, required fields, missing-value meaning or calculation semantics requires a new major schema version and explicit deterministic migration; prior artifacts remain immutable. Migration code, source/target hashes and migration fixtures are versioned and retained.

## 2. Canonical identities

Canonical JSON is UTF-8, sorted keys, compact separators, finite numeric values only, explicit nulls, normalized UTC integer milliseconds, and versioned units. Identity hashes are SHA-256 over a domain-separated canonical payload; readable labels are not identities.

| Identity | Required derivation |
|---|---|
| `strategy_id` | Stable strategy-family identifier and semantic version; independent of a trial's parameter values. |
| `config_id` | Hash of the complete normalized strategy, entry/exit, context, cost, sizing, instrument, timeframe, detector and execution policy configuration. |
| `event_id` | Prefer verified producer-native event identity. Otherwise use explicitly typed research identity derived from source/dataset hash, instrument, timeframe, detector version, direction, anchor/decision time and deterministic occurrence ordinal. Store `identity_kind` and `producer_association_status`; never imply equivalence between the two kinds. |
| `opportunity_id` | Hash of event identity plus instrument/timeframe/direction and the opportunity-generation version. Multiple strategy trials can refer to one opportunity. |
| `trial_id` | Hash of strategy ID, config ID, opportunity-universe ID, fold/partition ID (or explicit `all_history_exploratory`), cost-model ID, simulator version and seed where randomness affects outcomes. |
| `trade_id` | Hash of trial ID, opportunity ID, entry decision and deterministic within-opportunity trade ordinal. A rejected/unresolved opportunity has no executed trade ID but remains in the trial census. |
| `position_id` | Hash of portfolio-run ID and trade ID; carries explicit lifecycle and capital-allocation events. |
| `control_assignment_id` | Hash of actual opportunity, matching protocol/version, eligible pool fingerprint, segment, seed, draw index and control opportunity ID. |

All IDs are unique in their declared scope. Joins use IDs, never row order, rounded display timestamps, or positional array indices. Original producer IDs and legacy row offsets may be retained as lineage only.

## 3. Immutable dependency fingerprints

The run manifest pins hashes for raw dataset manifests and files; source archives or source commit plus dirty diff; detector and feature artifacts; complete normalized configuration; costs/venue assumptions; instrument metadata/version; simulator source and dependency lockfile; random generator/algorithm/seed; event/opportunity universe; matched-control pool/protocol; fold definition; benchmark/mark sources; and every parent artifact used for reconstruction. Content hash, schema version, canonical path/URI, row count, coverage and validation status are recorded. Reconstructed fields must be deterministic from these immutable dependencies and their transform version.

Dependencies form a directed acyclic graph. Registry publication is transactional and idempotent by artifact identity. Invalidation is selective: source/dataset/detector/feature changes invalidate dependent universes and outcomes; configuration/cost/simulator changes invalidate affected trials/outcomes; control protocol/pool/seed changes invalidate controls and paired results; fold/selection changes invalidate fold selection and inference but not fold-independent raw outcomes; bootstrap/inference changes invalidate statistical results only. Never overwrite an accepted artifact in place.

## 4. Opportunity, trial, outcome and trade records

`trial.v1` has one row per enumerated configuration × opportunity, including every rejection and failure. Required fields: `trial_id`, `strategy_id`, `config_id`, `opportunity_id`, `event_id`, instrument/base/quote, timeframe, detector/version, direction, entry and exit policy IDs, context ID/hash, fold/universe IDs, eligibility inputs and their availability times, status (`eligible`, `rejected`, `invalid`, `missing_input`, `unresolved`, `simulated`), reason code, and outcome reference when present. This is the census denominator; do not publish survivor-only trial files.

`trade.v1` represents an executed or hypothetical single-opportunity lifecycle and includes:

- Identities and all trial/config/source/dependency references above.
- `signal_time_ms`, `decision_time_ms`, maximum feature `available_time_ms`, `entry_decision_time_ms`, `entry_time_ms`, `exit_decision_time_ms`, `exit_time_ms`, `outcome_available_time_ms`, and `outcome_resolved_at_ms` as UTC epoch ms. Null means unavailable, not zero. Decision-time inputs must have availability no later than decision. Training eligibility requires all actual and control outcomes resolve strictly before the fold's purged cutoff.
- Entry/exit raw and executed price, instrument quantity, executed notional in quote currency, entry/exit fee rates and amounts, slippage rates and amounts, financing rate/amount, other explicit cost amounts, quote currency, conversion source/time where needed, gross PnL, net PnL, and net return with its denominator (`entry_notional`, allocated risk, or portfolio equity; never ambiguous).
- Initial stop/target prices and distances, initial risk amount, planned/actual holding bars and elapsed duration, exit reason, MFE/MAE values with units, measurement interval and price convention.
- `outcome_status`: `resolved`, `unresolved_gap`, `unresolved_tail`, `invalid_geometry`, `rejected_before_entry`, `missing_source`, or another versioned reason. Unresolved outcomes have no fabricated return; retain the last observable timestamp and reason. A missing exit is not a zero return.
- Segment ID, entry/exit segment, overlap group and capital occupation interval. Positions include ordered lifecycle events (accepted, reserved, opened, resized, reduced, closed/rejected), quantities, cash/margin deltas, realized/unrealized PnL, and mark references. Failed/rejected opportunities remain in `trial.v1` even when there is no `trade.v1` row.

## 5. Portfolio marks, overlap and capital

`position.v1` stores or deterministically reconstructs position lifecycle, quantity/notional, entry/exit times, cash and reserved-capital deltas, marks, fees/funding, realized/unrealized PnL and close status. `daily-mark.v1` has one row per declared calendar day and portfolio/currency with beginning/ending cash, marked position value, equity, gross/net exposure, fees/funding, daily return, active-position count, missing-mark disposition and source IDs. Distinguish inactive zero-return days from missing/unvalued days. Include every overlapping open position at each mark. Capital conservation is checked from immutable lifecycle deltas; negative equity, stale marks, missing currency conversion and unresolved positions receive explicit status, not a repaired balance. This is a simulation ledger contract, not an allocator policy; QEPR-D/V35.5 compatibility must be demonstrated separately.

## 6. Matched controls and walk-forward compatibility

Control draws are reproducible from a named RNG/algorithm/version, seed, draw index, actual opportunity, matching-protocol hash, eligible-pool hash, segment and nested draw size. Persist each assignment (or a compact immutable assignment vector plus all fingerprints); preserve control opportunity identities, geometry provenance (`independent` or `transferred`), sampled return/status and reuse/overlap counts. Pools contain only causally available same-segment eligible controls; insufficient pools produce explicit shortfall, never fallback. Common nested draws must have prefix equality. Retain unresolved actual/control dispositions and do not silently drop pairs.

Every outcome records decision/entry/exit/outcome-availability times and a fold-independent immutable outcome interval so downstream code can form expanding/rolling chronological partitions, inner folds, strict outcome purges and embargoes without rerunning fills. Fold, training cutoff, evaluation interval, purge/embargo rule, feature availability and control outcome resolution must be explicit. Evaluation data cannot alter training thresholds, eligibility, selected IDs or configuration hashes. Preserve daily numerator/denominator streams and complete opportunity/trial census for inference; raw event/trade counts are not independent sample sizes.

## 7. Search universe, shards, checkpoints and publication

Before execution, publish a universe manifest identifying the deterministic enumerator/version, complete candidate dimensions, expected configuration/opportunity/trial counts, every trial ID or a compact reproducible enumeration recipe, and all eligibility/rejection dispositions. A changed enumeration is a new universe version. Shards are disjoint deterministic partitions of the complete universe and declare shard key/range, input/config/dependency hashes, expected and completed counts, status, retries, elapsed time, peak RSS, CPU utilisation, worker/thread limits, storage throughput and output hashes. Checkpoints are atomic and resumable from the last fully validated shard. Retries may reuse only a hash-identical successful shard.

The registry publishes manifests/artifacts and dependency edges in one transaction after content validation. Artifact visibility is all-or-nothing. Corrupt or orphan staging objects are recoverable/quarantined on restart. Readers validate hashes and schema before consumption. Registry mutations use the shared lock/transaction protocol; one bounded writer is preferred. Broad publication is blocked on representative compatibility acceptance from Agent 2.

## 8. Historical classification and limitations

Evidence is labeled `E0` invalid/fixture-only, `E1` exploratory historical, `E2` training-qualified, `E3` retrospective chronological, `E4` frozen forward paper, or `E5` operationally accepted. Each artifact states evidence class, acceptance gates passed/failed, complete trial census coverage, input/code/config hashes and known limitations. Synthetic/reference fixtures are E0; selected historical results remain exploratory unless all applicable QEPR A gates pass.

Historical OHLCV replay IDs remain research identities unless verified producer-native lineage is supplied. Aggregate candles cannot prove trade-level producer episodes, actual signal delivery, maker fills, borrow availability, or live detector configuration. Replay equality against a prior replay is not by itself parity at the production boundary. Such limitations are carried into every downstream claim; no identity transfer, missing lineage, unresolved outcome or absent cost is inferred away.

## 9. Compatibility handshake and acceptance record

Agent 1 publishes this exact version/hash in Beads and provides a small representative artifact generated by the actual simulation pipeline and frozen configuration, with immutable dependencies and deterministic repeated-run evidence. Agent 2 independently validates schema/hash/identity uniqueness, causal timestamps, accounting, outcome completeness and unresolved reasons, overlaps/marks, control seed reproducibility, fold/purge compatibility, schema migration and manifest/registry integrity. Agent 2 also runs an end-to-end consumer compatibility test against this artifact. Both parties record acceptance of the same version and SHA-256. Any gap is recorded in Beads or a versioned addendum before dependent broad publication; incompatible essential fields stop only affected shards. Neither party changes v1 semantics unilaterally.

Record both acceptance decisions in the active QEPR Beads work package with this exact file path, SHA-256, representative artifact and manifest hashes, consumer command/result, known gaps and date. Do not edit this frozen contract to record acceptance; any contract change creates a new version.
