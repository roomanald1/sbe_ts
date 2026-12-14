QEPR-B — Research Data Architecture and Experiment Schemas

## Revision authority — 13 December 2026

This v1.1 suite preserves the original research contracts except where explicitly amended. Read QEPRv1.1_E.md first for current gates, dependencies and execution checkpoint. Its explicit amendments supersede stale sequencing/status statements; A owns mathematics, B data, C inference, D allocation, and the master owns scope. Unresolved conflicts block only the affected experiment. Numerical defaults require pre-run freeze; no retrospective threshold changes. V35.5 final acceptance and revision are pending verification, not assumed. No production changes, policy publication, deployment, live trading or push are authorised by this revision. WSL-first isolated research; use agents only for demonstrated gaps. Resume at Step 19 after engineering freeze and user execution approval.

Version: 1.1 — implementation checkpoint, 13 December 2026 | Parent: QEPR v1.1 | Companion: QEPR-A
0. Implementation checkpoint — 13 December 2026
Status: partial implementation; QEPR-B and QEPR-00 not accepted. All evidence E0. User-supplied WSL execution logs establish the following results. The scripts are reference implementations, not production services. Do not repeat completed work unless inputs changed, evidence is missing, or a specific acceptance gap requires it.
Work	Verified result	Remaining disposition
B1 qepr_b.py	59 source and 624 data hashes verified; seven immutable manifests; 280,906 candles, 1,306,597 trades, 161,625 paired observations, 5,549 candidates, 338 survivors. Repeat run 1.681s; identical manifest IDs.	Complete typed import of trade/control/candidate ledgers; archive recovery and full provenance acceptance. Repeat run consistent with cache reuse, not proof of all cache semantics.
B2 qepr_b2.py	955,069 event/feature rows, 29 detectors, seven timeframes, zero duplicate event IDs, 129 missing entries, 47 columns; 9.297s.	Detector prefix invariance and explicit durable event-key joins remain.
B3 qepr_b345.py	38 columns independently checked over 955,069 rows; historical returns, SMA distances/slopes, Wilder ATR/RSI, volume, flow, volatility, candle geometry, source geometry, timing and entry-derived risk/reward.	Source geometry extraction is not independent detector recomputation or causal certification.
B4 qepr_b345.py	Separate typed decision and entry NPZ files, shared dataset-scoped int64 row IDs, checksummed manifest.	Full feature catalog, validity/missing dispositions, explicit event-key mapping, availability lineage and consumer enforcement.
B5 qepr_b345.py / qepr_b67.py	Registry migrated E0–E5 with backup; six migration/publication self-tests passed. Recursive dependency and cache key fixtures; actual SIGKILL staging and SQLite rollback fixtures passed.	Integrate dependency graph and recovery into actual registry/publisher; orphan reconciliation, concurrent publication, stale checkpoints, corruption and selective invalidation.
B6 qepr_b67.py	Same-segment, nested deterministic sampling, coverage shortfall, reuse/overlap fixtures passed.	Historical adapter, causal matching strata, fold boundaries, common draws, both geometry modes and historical simulations under QEPR-C.
B7 qepr_b67.py	Cash conservation, partial reservations, duplicate fills and oversell rejection fixtures passed.	Long-only unleveraged prototype; full ledger, shorts, financing, FX, mark freshness, daily reconciliation and allocation under QEPR-D.
B8	Not executed.	Zero-warmup prefix invariance, gap-boundary replay, production reuse matrix and final acceptance after V35.5.


Recorded evidence and locations
Scripts are currently run from ~/dev/sbe_ts/research/ using ~/btc_backtest/.venv/bin/python for B2/B345/B67 (system Python lacks NumPy). Preserve these scripts and hashes before relocating to an approved isolated worktree. Do not commit or move files during V35.5 without coordination.
- B1 repeat experiment: 6dca453e6dca4a06972c656a2c3ba7ae; seven manifests in ~/qepr/manifests/.
- B2 report: ~/qepr/reports/b2-69ea2eecd3d3db43701014cc7f78914c5aa0387555b77f101516d18b835f1614.json.
- B345 experiment: 6ffdef5818824bb8a82df818ddc6c1e2; elapsed 20.002s. Dataset: ~/qepr/datasets/b345-60a1f4d91e3a4d3db28fa18dfce45a40e42b014e681735763f79f8733165b87d/ containing decision.npz, entry.npz, manifest.json. Matching report in ~/qepr/reports/ with the same basename and .json extension.
- Registry: ~/qepr/registry/experiments.sqlite; pre-migration backup ~/qepr/registry/backup-fc28dff8722d48cc902224d804f8fea0.sqlite.
- B67 report: ~/qepr/reports/b67-28ac8f6b3b90a80059d50d4ba97b21b8abd0fd24d1a88e11b1fde2bcf4e632aa.json; source SHA-256 5c58a8e09cda7996fdfb9498d713a6feb65f83fc4086a6c73188b0d523d417c8; ten synthetic test groups passed, 0.179s. Report status prototype_tests_passed, not integrated acceptance.
Detector census: 15m 482,947; 30m 243,636; 1h 122,027; 2h 61,526; 4h 30,328; 12h 9,901; 1d 4,704. Total 955,069. Missing entries remain ineligible for the legacy immediate-next-open simulation, not a blanket rejection of all alternative entry rules.
Known implementation deviations — resolve before acceptance
- Legacy arrays use NaN and -1 sentinels; the typed split preserves them. Add explicit validity masks and missing dispositions at adapter boundaries; do not silently interpret -1 as an array index.
- B2/B345 hash maps include absolute paths in semantic identities. Introduce relocatable canonical keys with versioned migration, retaining old evidence. B2 returns an existing report without independently verifying its report contents; B345 verifies cached output hashes but full manifest/registry reconciliation remains outstanding.
- B345 row IDs are positional within a versioned dataset, not durable cross-dataset occurrence IDs. Publish explicit event-key mapping and test shuffled joins. Native geometry and expiry remain conditionally available pending prefix invariance.
- Entry-only columns: entry_idx, entry_raw, risk_pct, reward_pct, reward_risk. Prevent their use as decision predictors, including through downstream transforms. The typed split alone does not prove all other fields causal.
- Registry migration permits E4/E5 values but does not establish promotion authority. B345 registers outputs and checkpoint, not the complete transitive dependency graph. B67 tests isolated temporary fixtures, not actual pipeline recovery. B2 and B67 reports need registry linkage.
- No historical matched-control recalculation, full portfolio replay, new trading-edge evidence or production reuse acceptance has occurred. Runtime figures are observed wall times, not cold/warm benchmarks or throughput gates.
1. Agent mandate and scope
The user authorised an exception for isolated offline foundations B1–B7 while V35.5 continues. That exception has been exercised; it does not authorise full QEPR execution. Remaining production-dependent work requires V35.5 engineering completion and user authorisation. Start with QEPR-00 only. This document supplements the master plan and QEPR-A; it does not authorise later packages, production changes, deployment, policy publication, live trading or remote pushes. Preserve V13 evidence and existing operational contracts. Use Beads for dependencies and bd remember for confirmed reusable discoveries. Keep builds serialized and research isolated. A negative result is a completed experiment, not a reason to revise acceptance retrospectively.

The architecture below remains the target research contract. Section 0 records implemented subsets and known deviations; unverified interfaces remain proposals, not claims about existing APIs. Verify actual schemas and reuse suitability before implementation. Prefer small adapters and existing numerical implementations over a new service or framework. Do not introduce a database server, distributed scheduler or new production service for this work.
2. Existing assets and migration baseline
Asset	Location relative to home	Expected baseline
Enriched candles	btc_backtest/v132_btcusdt_15m.csv	280,906 rows; 22 gaps; 278 missing candles
Detector replay	btc_backtest/v132_readiness	955,069 zero-warmup events
Feature cache	btc_backtest/v135_results/features.npz	955,069 rows; 47 columns; metadata.json
Candidate census	btc_backtest/v139c_results/candidates.csv	5,549 retained configurations, not full search space
Parameter trade ledger	btc_backtest/v139e_parameters/trades.csv	1,306,597 trades
Paired observations	btc_backtest/v139e_results/paired_observations.csv	161,625 rows
Matched survivors	btc_backtest/v139e_results/matched_both.csv	338 configurations
Handover	qepr_handover	59 source and 624 data/output checksums
Rust replay	dev/sbe_ts/src/rust/backtest	historical validation, aggregation and detector replay; source protection required


Verify manifests and archive integrity before relying on these counts. Record actual file headers, types, checksums, source revisions and discrepancy dispositions. Do not overwrite originals. Preserve full historical search provenance; the retained candidate ledger cannot substitute for training-only reconstruction of the original search. Import via versioned adapters, retaining source file hash and row locator. Never infer missing operational lineage from historical row indices.
3. Proposed storage layout
Use a configurable research root, initially ~/qepr, separate from ~/btc_backtest and the production repository. Keep source and small documentation/configuration files in an isolated research worktree after approval; large datasets and build outputs remain outside Git.
~/qepr/
  registry/experiments.sqlite
  manifests/
  raw/                    # immutable acquired source objects
  datasets/               # validated, versioned market datasets
  cache/
    bars/
    detectors/
    features/
    controls/
    simulations/
  runs/<experiment_id>/
    config.json
    manifest.json
    checkpoints/
    outputs/
    logs/
  staging/                # incomplete artifacts, never accepted inputs
  reports/
Prefer existing CSV/NPZ for initial compatibility. Benchmark Parquet with Arrow-compatible typed columns for large tabular ledgers and memory-mapped NumPy arrays for numerical kernels; add dependencies only when justified. SQLite is a proposed local metadata registry, not a store for every simulated trade. Use one registry writer or short transactions with bounded retries. No operational database access. Partition large data by dataset version, venue, instrument, timeframe and coarse calendar period (year/month as justified); avoid millions of tiny files. Use explicit schemas, not inferred CSV types. Compression, partition sizes and row-group sizes must be benchmarked on representative workloads.
4. Identity, units and time contracts
All timestamps are signed int64 UTC epoch milliseconds unless source precision requires a separately declared nanosecond field. Use half-open intervals [start,end). Distinguish event time, availability time, decision time, order time, fill time, outcome end and ingestion time. Historical acquisition time is not historical availability time; document availability assumptions and latency. A candle is usable only after its close and assumed publication delay. Do not use the next open as a decision feature. If next-open fill is assumed at the same timestamp as a decision, mark it as an idealised execution assumption and test delayed fills.

Use decimal returns and ratios, bps for cost inputs, explicit currency, quantity units, instrument type, contract multiplier and settlement convention. Use float64 for research numerical arrays; reconcile monetary ledgers with declared precision/tolerance and use existing exact monetary types where appropriate. No implicit FX conversion. Missing values are null with a disposition, not zero, empty string or arbitrary sentinel. Reject nonfinite accepted numeric fields.

IDs are namespaced and schema-versioned. Use SHA-256 of canonical UTF-8 JSON for deterministic research keys; define sorted keys, stable numeric representation, explicit nulls, no NaN, and ordered versus unordered collections. Use domain separation (e.g. qepr:feature:v1). Hash file bytes independently. For large datasets hash a sorted manifest of relative paths, byte sizes and content hashes. Do not hash absolute paths or run timestamps into semantic cache keys. Include all relevant input hashes, algorithm versions, source/dependency fingerprints, parameters and schema versions. Preserve raw source IDs separately. Research occurrence IDs, trade fingerprints and statistical clusters are NOT authoritative operational opportunity identities. Optional producer identity may be carried only when supplied and verified under its actual contract.
5. Dataset and market-data schemas
The following are logical schemas; physical encoding may differ but semantic fields and validation must be preserved. PK = primary key, FK = foreign key. Nullable fields require explicit disposition when absent.
dataset_manifest
dataset_id PK, schema_version, source_provider, source_uri_or_locator, acquisition_utc_ms, source_hashes, parent_dataset_ids, transformation_hash, venue, instrument_type, coverage_start_ms, coverage_end_ms, row_count, gap_count, missing_count, rejected_count, availability_model_id, partition_manifest, validation_status, limitations

Record original archives, duplicate/anomaly treatment and data license/access limitations. Corrections create new versions; do not mutate accepted datasets. Track exact coverage per instrument and required field, not just global start/end.
instrument_master / eligibility_history
instrument_id PK, venue, native_symbol, base_asset, quote_asset, settlement_asset, instrument_type, contract_multiplier, quantity_unit, tick_size, lot_size, effective_from_ms, effective_to_ms, known_at_ms, source_ref

Use versioned instrument metadata with composite identity or version key for effective intervals. Eligibility history: instrument_id FK, effective_from_ms, effective_to_ms, known_at_ms, listing_status, liquidity_measure, history_available, long_available, short_available, borrow_status, fee_schedule_id, eligibility_reason, source_ref. Unknown short availability is not permission to assume borrow. Preserve delisted and inactive instruments. Point-in-time joins require both effective and known-at conditions. The proposed BTC/ETH/SOL/BNB/XRP/ADA/DOGE/LINK/AVAX/LTC universe is a hypothesis, not a survivor-only universe. Initial ten-asset acquisition and causal preparation belong to QEPR-00; QEPR-04 owns formal asset selection.
bars
PK (dataset_id,instrument_id,timeframe_ms,open_ms); fields end_ms, available_ms, open, high, low, close, volume, volume_unit, taker_buy_volume nullable, signed_flow nullable, trade_count nullable, segment_id, source_ref, completeness_status.

Validate aligned timestamps, strictly ordered unique keys, finite positive OHLC, high/low envelope, nonnegative volume, buy volume within total, and signed flow consistent with (2*buy_volume-volume)/volume where units match. Zero volume has undefined signed flow. Derived bars require complete contiguous constituent intervals and use first open, maximum high, minimum low, last close, summed volume and volume-weighted flow. Availability is no earlier than the latest constituent availability and bucket close. Never bridge gaps or forward-fill prices for execution. Preserve explicit gap table: dataset_id,instrument_id,start_ms,end_ms,missing_count,reason,discovery_source.
optional richer market data
Trades: native trade ID, instrument, event/availability times, price, quantity, aggressor side, source lineage. Quotes: bid/ask prices and quantities, sequence, event/availability times, completeness. Funding/borrow/fees: instrument, effective/known-at times, rate, interval, currency, source. Order-book snapshots/deltas must preserve sequence and gap recovery. Only implement when required by approved packages. OHLCV cannot certify maker fills, queue position or sub-minute strategy behaviour.
6. Detector and feature caches
detector_events
research_event_id PK, dataset_id FK, instrument_id, timeframe_ms, detector_id, detector_version, detector_config_hash, occurrence_key, event_type, direction, observed_ms, confirmed_ms nullable, available_ms, decision_eligible_ms, source_bar_refs, segment_id, native_geometry, lifecycle_status, producer_identity nullable, producer_identity_disposition.

Preserve detector lifecycle and recognition time separately from historical pivot time. Never rewrite earlier events when later confirmation arrives. Stable research IDs derive from reproducible source/event coordinates and detector version; if native IDs are nondeterministic retain them as provenance and use a separately documented deterministic research key. Do not deduplicate distinct occurrences by geometry or timestamp alone. Validate prefix invariance, including zero warmup and gap boundaries. Cache detector outputs by exact input, detector code/config and warmup policy. Reuse existing Rust replay where suitable; do not run it per strategy configuration.
feature_catalog / feature_values
Catalog: feature_id, version, definition, units, dtype, input_fields, lookback, cadence, warmup, availability_rule, missing_policy, code_hash.

Values: feature_set_id, research_event_id FK, decision_ms, max_input_available_ms, segment_id, feature_values, validity_mask, missing_reasons. Prefer typed wide arrays with explicit column metadata and row-key mapping over repeated JSON in hot loops. All inputs must be available by decision time. Fit normalisation, imputation (if justified), quantiles and regime thresholds on training data only; store fitted transform ID and cutoff separately from raw causal features. No entry fill, realised entry geometry, exit or future-horizon continuity in predictor columns. Keep outcome/label tables physically or logically separate. Verify row alignment against explicit keys, never assume two files share order.
7. Strategy, simulation and execution contracts
strategy_config
strategy_id PK, family_id, detector_refs, instrument_eligibility_rule, timeframe, direction_rule, entry_rule, exit_rule, risk_rule, feature_filter, parameter_values, required_data, cost_model_id, execution_model_id, code_hash, schema_version.

Canonical strategy identity includes all economic behaviour and parameter semantics; display labels are not identity. Store complete predeclared search-space manifest, enumeration rules, trial IDs, skipped/rejected configurations and reasons. Exact economic duplicates remain linked to original trial IDs. Do not silently shrink the search census to full-history survivors.
simulation_trade / opportunity_disposition
Trade fields: trade_id PK, simulation_id, strategy_id FK, research_event_id FK, instrument_id, direction, decision_ms, intended_entry_ms, entry_fill_ms, exit_fill_ms nullable, outcome_end_ms nullable, entry_price, exit_price nullable, quantity, entry_notional, initial_risk, stop_target_geometry, gross_pnl, fee_pnl, financing_pnl, other_cost_pnl, net_pnl, gross_return, net_return, hold_ms, exit_reason, mfe nullable, mae nullable, outcome_status, execution_model_id, cost_model_id, source_refs.

Use signed cash flows with documented sign convention; reconcile net P&L to components. Slippage embedded in fill prices is not charged again. For partial fills retain child fill records with time, quantity, price, fee, currency and simulated/observed flag. Unresolved outcomes have null realised return and explicit status. Keep decision eligibility and subsequent data loss separate. Store rejected, expired, nonfilled, capital-blocked and unresolved opportunities in a disposition table; report denominator coverage. No future-continuity filter at entry. Preserve immutable initial risk. Use QEPR-A cost and risk definitions; candle execution is simulated, never observed.

Cache simulation results only when all relevant inputs match, including costs, execution assumptions, strategy parameters, data and horizon. Reuse independent opportunity outcomes across folds only if simulation semantics are fold-independent; selection, capital contention, fitted parameters and stateful non-overlap may require replay. Never reuse full-history fitted decisions as training-only results.
8. Matched controls and statistical evidence
control_assignment
assignment_id PK, matching_protocol_id, actual_event_id, matching_stratum, segment_id, seed, draw_rank, control_entry_id, control_entry_ms, exclusion_rule_version, eligible_pool_size, coverage_status.
paired_outcome
assignment_id FK, strategy_id, actual_trade_id, control_trade_id, geometry_mode, actual_net_return, control_net_return, uplift, actual_outcome_end_ms, control_outcome_end_ms, outcome_status.

Use deterministic common draws across comparable configurations, same contiguous segment, actual excluded, and documented detector/timeframe/direction exclusions. Test 5/20/50 controls using nested draws where feasible. Preserve individual controls, not just averages; record reuse, overlap, matching coverage and inadequate pools. Independent-risk and transferred-risk controls are separate modes. Include unfiltered detector and passive benchmarks. Historical control selection must not be confused with an executable signal. Fold-specific control pools must respect the fold's information and outcome boundaries; do not borrow evaluation outcomes for training inference.
statistical_result
experiment_id, fold_id nullable, candidate_id, metric_id, estimator_version, estimate nullable, lower_bound nullable, upper_bound nullable, confidence_level, nominal_n, effective_n nullable, active_days, coverage, block_length, resample_count, seed, benchmark_id, multiplicity_family_id, adjustment_method, evidence_class, disposition, limitations.

Follow QEPR-A formulas and dependence-aware inference. Preserve aligned daily return matrices, shared bootstrap draw IDs, tested family census and adjusted versus nominal results. Missing metrics remain undefined with reasons. No promotion from nominal full-history significance.
9. Walk-forward, daily returns and portfolio evidence
fold_definition / selection_decision
Fold: fold_id, experiment_id, train_start_ms, train_end_ms, evaluation_start_ms, evaluation_end_ms, purge_rule, embargo_rule, transform_ids, selection_rule_hash, eligible_trial_manifest.

Selection: fold_id, strategy_id, training_metrics_ref, normalisation_ref, score nullable, rank nullable, selected, rejection_reason, decision_hash.

Training outcomes must resolve before evaluation cutoff; purge overlaps and record exclusions. Nested validation and precise selection algorithm belong to QEPR-C. Preserve evaluation failures, not only winners. All previously examined historical periods are retrospective evidence.
daily_return
stream_id, utc_day, strategy_id nullable, portfolio_id nullable, opening_equity, closing_equity, external_flow, realised_pnl, unrealised_pnl_change, fees, financing, net_return nullable, gross_exposure, net_exposure, active_positions, coverage_status, mark_source, currency.

Unique (stream_id,utc_day). Distinguish complete inactive days (zero P&L) from missing marks or unresolved evidence. Use aligned calendars for covariance and factor regression. Do not sum overlapping trade returns to create portfolio returns. Declare capital denominator for standalone strategy streams. Include benchmark streams under comparable costs and periods.
portfolio_ledger / portfolio_snapshot
Ledger: portfolio_id, sequence, event_ms, event_type, instrument_id nullable, position_id nullable, order_id nullable, strategy_id nullable, cash_delta, reserved_delta, quantity_delta, liability_delta, fee, financing, currency, source_ref, rejection_reason nullable.

Snapshot: portfolio_id, event_ms, sequence, cash_total, cash_available, cash_reserved, marked_asset_value, liabilities, equity, gross_exposure, net_exposure, drawdown, mark_coverage.

Cash available plus reserved reconciles to cash total under the declared accounting model. Equity equals cash plus marked assets minus liabilities; reservations are not additional assets. Short and derivative accounting require explicit instrument-specific treatment. Enforce initial gross exposure <=1x and no unavailable-capital reuse. Record all simultaneous signals and deterministic priority; allocation algorithm belongs to QEPR-D. Reconcile ledger to snapshots, daily returns and final positions. Missing marks block accepted risk calculations rather than imply zero P&L.
10. Experiment registry and evidence lifecycle
The local SQLite registry exists and has been migrated to E0–E5. The table below describes its current physical keys (remaining metadata fields are target requirements):
Table	Key fields
experiments	id PK, parent_id, package, hypothesis, config_hash, source_hash, dataset_manifest_hash, seed, status, evidence_class, created_ms, finished_ms, decision, limitations
artifacts	id PK, logical_type, schema_version, content_hash, path, byte_count, row_count, validation_status
experiment_artifacts	experiment_id FK, artifact_id FK; composite PK
dependencies	child FK, parent FK, role; composite PK
trials	experiment_id, trial_id, strategy_id, fold_id, status, reason, result_ref
checkpoints	experiment_id, stage, shard_id, input_hash, output_hash, status, updated_ms
decisions	experiment_id, gate_id, protocol_version, outcome, evidence_refs, reason


Separate execution status (planned/running/interrupted/failed/completed) from research disposition (pass/reject/insufficient/invalid) and evidence class E0–E5 from QEPR-A. Completed rejected experiments are retained. An experiment ID identifies a run; semantic config hash identifies reproducible inputs, not run time. Reruns receive new IDs and link to parents. Record exact commands, environment/package versions, compiler/build flags, hardware, thread counts, runtime, peak memory and output size. Store search census, folds, cost assumptions, selection rules, random generator algorithm/version and output checksums. No historical record may be published as operational evidence. E4/E5 require their own approved forward/operational contracts, not a registry flag change.

Example manifest (illustrative, not a real experiment):
{
  "schema_version": 1,
  "experiment_id": "example-only",
  "package": "QEPR-00",
  "hypothesis": "Legacy imports reconcile without changing evidence",
  "parents": [],
  "input_manifest_hashes": [],
  "source_hash": null,
  "config_hash": null,
  "seed": 13904,
  "status": "planned",
  "evidence_class": "E0",
  "artifacts": [],
  "limitations": ["Illustrative schema; not executable until inputs resolved"]
}
Required hashes must be resolved before execution. Do not use example IDs as actual records.
11. Dependency graph, cache invalidation and restart
raw -> validated bars -> detector events -> causal features
                      -> benchmark returns
features + strategy configs + execution/cost model -> simulation outcomes
features + matching protocol -> control assignments -> paired outcomes
outcomes + folds + training transforms -> statistical results -> selection
selection + market marks + allocation rules -> portfolio ledger -> daily returns
portfolio results -> stress tests / adaptive research -> approved forward protocol
A cache hit requires matching semantic key, schema, completed manifest and verified content hashes. Changed fee model invalidates affected simulations and downstream results, not raw bars or detector events. Changed detector code invalidates affected detector outputs and dependent features/simulations. Changed fold or ranking rule invalidates selection and dependent portfolios, not independent causal features. A changed source dataset invalidates dependent partitions; rolling features require lookback overlap, stateful detectors may require replay from a verified checkpoint or segment start. Do not assume partition independence. Record transitive dependencies and invalidation reason. Preserve old immutable artifacts.

Write to staging, validate schema/counts/checksums, flush and atomically rename within the same filesystem, then register completion transactionally. Recovery reconciles orphaned published artifacts and registry rows; never treat partial outputs as complete. Checkpoint by deterministic shard with input and output hashes; resume only compatible shards. Ensure duplicate workers cannot publish conflicting results for the same key. Test interrupted writes, corrupted files, stale checkpoints and concurrent publication. No deletion of referenced evidence; cache garbage collection is dry-run first and user-authorised for destructive actions.
12. Computational ownership and efficiency
Python/NumPy/Numba remains the reference for vectorised research, feature transforms, simulation and statistical experiments where already effective. Rust remains the production detector replay path and candidate for measured expensive kernels. Assess Learning bootstrap/SPA and Scout ledger, Position Management risk metrics, AutoTrader covariance and Insights volatility as specified in QEPR-A. Classify reuse unchanged/adapter/pure extraction/research-specific/incompatible/unverified. Do not expose private APIs broadly or rewrite functioning code solely for language consistency.

Use batched contiguous arrays, stable integer row keys, shared read-only caches, bounded parallel workers and deterministic reductions. Avoid per-trade JSON, repeated CSV parsing, repeated feature computation and unnecessary full workspace builds. Prevent nested thread oversubscription (Numba/BLAS/Rust worker counts). Set explicit CPU/RAM/disk budgets after measuring actual hardware; leave headroom for the OS and other workloads. Estimate output size before large parameter sweeps. Benchmark cold/warm cache, wall time, peak RSS, disk I/O, rows/s and numerical parity on representative subsets. Do not invent throughput acceptance targets before baseline. Only migrate to Rust when measured benefit or integration need justifies it.
13. Validation fixtures and acceptance
Fixture	Expected behaviour
Duplicate identical candle	Document deduplication; conflicting duplicate quarantined
Missing constituent candle	No complete aggregate across gap
Zero volume	Undefined signed flow
Future-confirmed pivot	Not available before confirmation
Prefix replay	Earlier accepted events unchanged when future bars appended
Shuffled feature rows	Join by key; reject missing/duplicate keys
Future outcome in feature set	Reject leakage
Training trade crosses cutoff	Purge and record reason
Control in different segment	Reject assignment
Same seed and inputs	Same control draws and semantic output
Missing future price	Unresolved outcome, not silently dropped
Inactive versus missing day	Zero P&L only for complete inactive day
Cash 100, reserve 40	Available 60; equity unchanged
Simultaneous orders exceed cash	Deterministic rejection; no double spending
Changed cost model	Simulation cache miss; detector cache hit
Changed source hash	Dependent cache invalidation
Interrupted write	No accepted partial artifact; restart safely
Corrupted artifact	Hash failure and quarantine
Historical evidence marked operational	Reject promotion


Run small independent numerical fixtures before expensive workloads. Require Python/Rust parity within predeclared metric-specific tolerances where both implementations exist; IDs, counts, dispositions and time boundaries must match exactly. Record test commands and results. QEPR-B acceptance requires verified manifests, explicit schemas, deterministic keys, causal availability, cache dependency correctness, reproducible restart, conserved ledger interfaces, missing-data dispositions and operational isolation. Implement only the subset needed for the active package; later schemas are contracts, not a mandate to build unused infrastructure now.
14. Remaining agent execution order (after authorisation)
1. Read master plan, QEPR-A/B v1.1, QEPR-C/D/E when available, repository instructions and active Beads state. Verify V35.5 completion and isolation. Preserve the four reference scripts, manifests, reports, typed datasets and registry backup; record their exact locations and hashes in Beads. Use bd remember for confirmed reusable discoveries.
2. Reconcile the checkpoint evidence against actual files and registry. Verify hashes and existing outputs rather than rebuilding them. Resolve changed inputs, missing evidence or schema discrepancies only. Protect the Rust backtest crate and original V13 evidence.
3. Close adapter and identity gaps: typed trade/candidate/control imports, durable event-key mapping, validity masks, feature availability contracts, relocatable semantic keys, explicit provenance and shuffled-join tests. Reuse B2/B345 calculations and datasets.
4. Integrate B5 dependency and publication infrastructure with the actual registry. Test selective downstream invalidation, orphan reconciliation, corrupted artifacts, stale checkpoints, concurrent publication and process-kill recovery at real publication/registration boundaries. Retain immutable prior versions.
5. Run zero-warmup detector prefix invariance and gap-boundary fixtures using the existing Rust replay, with serialized builds. Audit lifecycle recognition and native geometry availability. Produce the production reuse matrix and numerical parity evidence; do not weaken operational contracts.
6. After QEPR-C methodology is frozen and authorised, adapt B6 to historical data, enforce fold-specific causal matching and outcome boundaries, and execute corrected controls in isolated outputs. Avoid redundant historical sweeps. Keep original V13 paired observations unchanged.
7. Complete only the ledger interfaces and conservation fixtures required for QEPR-00. Reuse B7; defer full portfolio replay and instrument-specific short/financing/FX allocation to the approved QEPR-D and portfolio packages. Do not mark prototypes as integrated implementations.
8. Record acceptance against every applicable Section 13 fixture, actual runtime/storage measurements, reuse matrix, unresolved blockers and refined next-package effort. Report QEPR-00 disposition and stop before QEPR-01 unless authorised. All current evidence remains E0.
Reuse the existing ten-asset ingestion under QEPR-00. Do not build full portfolio infrastructure or operational integration merely because future schemas appear here. QEPR-C defines selection algorithms; QEPR-D defines allocation and risk rules; QEPR-E defines package dependency and acceptance details. Resolve conflicts explicitly with the user rather than silently changing the master plan.

## Updated checkpoint
See E section 2 for completed prefix, multi-asset and replay work. Earlier checkpoint rows are historical snapshots, not outstanding-task lists. Final production parity, gap fixtures, stable joins, compression timing, availability, registry integration and representative historical controls remain open.

