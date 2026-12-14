# QEPR-E — Execution, dependencies and acceptance
Version 1.1 | 13 December 2026 | Companion to master and A–D

## 1. Authority and scope
This document controls current execution order and status, superseding historical checkpoint statements in the other documents. Preserve their detailed mathematical, data, selection and allocation contracts. No new production service, live database changes, deployment, policy publication, push or real-money activation. Approval to prepare this specification is not approval to execute later packages. Negative results are completed experiments, not grounds for changing gates. Record approvals and decisions in Beads and the experiment registry. Use WSL first, isolated ~/qepr outputs, existing Python/Numba and Rust replay; serialize Cargo builds. Do not repeat completed work unless inputs change or a specific discrepancy requires it.

## 2. Current checkpoint (reported WSL evidence, not independently rerun)
V35.5 performance and Scout storage acceptance reported closed; AutoTrader 567/567 serial, Insights 209/209 and Strategy 388/388 previously passed. Final canonical sbe_ts-ifb9.12.9 and affected regressions remain pending final report. FX chronology and trailing barrier fixture corrections reportedly passed focused lifecycle. Record final accepted commit, dirty-tree/source fingerprints, configuration, acceptance matrix and regression evidence before Step 19. No assumption that engineering closure proves profitability or live readiness.

| Work | Recorded result | Disposition |
|---|---|---|
| B1–B7 | 59 source and 624 data hashes; 955,069 legacy events; 38 independently checked feature columns; typed split and reference registry/control/ledger tests | Preserve; actual integration outstanding |
| C references | 45/45 fixtures | E0 reference evidence |
| Simulator | 24/24 fixtures | E0 reference evidence |
| Detector prefix | 21/21; 106,732 comparisons | Preliminary binary only |
| Feature prefix | 3/3; 5,016,124 comparisons | Preliminary; entry-only columns excluded from decision comparison |
| Compression prefix | 3/3; 47,994 comparisons | Known confirmation/entry timing defect remains |
| Corrected confluence | 3/3; 747,124 comparisons, zero changes | Preliminary BTC validation |
| Multi-asset data | 10/10; 2,666,118 15m candles | Coverage and hashes checked; source gaps remain |
| Step 18 replay | 70/70 asset/timeframe combinations; 8,666,377 events; 253.7s | Preliminary, not final parity |

Data: ~/qepr/market_data/SYMBOL/{candles_15m.csv,manifest.json}; raw archives ~/qepr/raw; replay ~/qepr/replay/SYMBOL/{raw,events_*.jsonl,manifest.json,replay.log}. Scripts ~/qepr/scripts/qepr_download.py, qepr_replay.py, qepr_confluence_v1.py; reference scripts ~/qepr/reference; validation reports ~/qepr/validation; registry ~/qepr/registry/experiments.sqlite. Reconcile actual paths/hashes before reuse. Ten symbols BTC ETH SOL BNB XRP ADA DOGE LINK AVAX LTC quoted USDT, seven timeframes 15m/30m/1h/2h/4h/12h/1d. Dataset end exclusive 2026-12-13 UTC. First observed bar is not proof of listing date. Fixed current universe is conditional research, not survivorship-free market selection. BTC legacy overlap 280,906 rows reportedly exact; 480 newer rows. Preliminary replay binary SHA256 580028791cad9e616509337591801b5f4909b2f7f43d0f84aff10db20f473cc5; do not assume final production parity. Raw event counts are not independent opportunities. All current QEPR implementation evidence remains E0; V13 findings exploratory.

## 3. Resume sequence — QEPR-00 only
1. Step 19: verify V35.5 closure, freeze revision and build isolated replay against accepted Insights code/config. Compare supported detector definitions, registration, warmup, availability, lifecycle, native geometry, gap handling and deterministic occurrence identity. Test representative prefixes and gaps, compare old/new outputs by explicit keys; invalidate only affected caches. If binary/adapter semantics differ, replay affected instruments/timeframes. Historical OHLCV cannot recreate absent trade-level producer lineage. Carry authoritative identities only if supplied under verified contract; otherwise use research IDs and explicit unassociated status. CONT-IB/CONT-FAKEY association does not justify other families or retroactive suppression.
2. Reconcile acquisition manifests, gap/anomaly disposition, point-in-time eligibility and actual availability. Investigate repair from verified archives; never invent candles. Preserve old versions. Initial ten-asset acquisition belongs here, not 04.
3. Produce durable event-key joins, validity masks, causal features and explicit entry-only arrays across all assets. Test shuffled joins, prefix mutation, gap boundaries and timing. Compression confirmation must be recorded at confirmation close even if subsequent entry is unavailable; execution deduplication is separate. Confluence decision eligibility must not depend on next-entry availability.
4. Integrate actual registry dependency graph, relocatable keys, hash validation, publication/restart and selective invalidation. Test real process-kill boundaries, orphan recovery, corruption and concurrent publication. Keep compact artifacts and one bounded writer.
5. Freeze representative matching protocol and integrate historical controls and simulator with typed data. Verify earlier valid controls, strict outcome availability, same segment, common nested draws, independent and transferred geometry, unresolved disposition and ledger conservation. Representative integration only; broad statistical inference belongs to 01/02.
6. Reconcile all 00 evidence, production reuse matrix, known limitations, source/config/data hashes, runtime and outstanding gates. Stop for approval before broad sweeps.

## 4. Dependency and acceptance matrix
| Package | Dependencies | Required completion evidence |
|---|---|---|
| 00 | Frozen V35.5, user execution approval | A1 integrity, representative adapters, parity, manifests, reproducibility and recovery; no known lookahead in accepted scope |
| 01 | 00 accepted, frozen C protocol | Full search census, training-only economics/sample/benchmark/inference, standalone marked streams; E2 only where A2–A5 pass |
| 02 | 01 interfaces and frozen selection | Nested chronological selection, purged outcomes, all folds and failures, A6–A8; E3 only if A1–A8 pass |
| 03 | 02 baseline | Causal regime thresholds, incremental chronological benefit and multiplicity control |
| 04 | 00 data and 02/03 evidence | Point-in-time asset eligibility, liquidity/costs, incremental asset benefit; no survivor-free claim without broader data |
| 05 | 02 marked streams, relevant 03/04 | Training-only clusters, overlap, factors, diversification comparisons |
| 06 | 05, D ledger and baseline parity | A9 conserved capital, D01–D12 comparisons, complete marks, risk and benchmark reconciliation |
| 07 | 06 | Adversarial execution/cost/statistical stress and declared failure envelope |
| 08 | 07 | Historical bootstrap and adaptive vs static comparison, decay/hysteresis, no promotion bypass |
| 09 | 08, operational dependencies, explicit approval | Frozen genuinely unseen paper evidence, A10; minimal authorised paper-only adapters allowed before 10 |
| 10 | 09 and explicit integration approval | Existing service ownership, migration/rollback, operational evidence gates; E5 only through accepted operational process |

A1–A10 retain A definitions. E0 insufficient/invalid, E1 exploratory, E2 training-qualified, E3 retrospective chronological, E4 frozen forward paper, E5 operationally accepted. A package can complete with no passing candidates. No promotion on elapsed time alone. No forced frequency or profitability. Each package report must include actual gate outcomes, failed hypotheses, source/config/data fingerprints, trial census, runtime/storage, evidence refs and next dependency. Stop at approval boundaries or genuine mandatory blockers; do not reopen accepted engineering absent demonstrated regression.

## 5. Decisions to freeze before relevant runs
- C: complete search and claim family, valid feasible multiplicity procedure, bootstrap generator and resolution, matching coverage and dependence estimator, outcome observation cutoff/follow-up and unresolved sensitivity, fixed rank conventions, sample floors and any low-frequency route. If inference cannot be validated, descriptive/exploratory only. No full-history survivor restriction. Evaluate frozen algorithm as primary outer claim; all 2019–2026 history already examined.
- D: initial capital, USDT valuation convention, costs and stress, liquidity and risk limits, solver/shrinkage, rebalance cadence, exact V35.5 allocator parity. Initial spot longs only; hypothetical shorts separate until verified borrow/collateral. No leverage rescue. Standalone marked returns generated early for C; full shared-capital ledger later. Compare cash, passive BTC, point-in-time diversified exposure and existing daily portfolio.
- 08: bootstrap historical priors and candidate priority from validated research; compare full/365/180/90/30/7-day windows. Record cutoff, incremental catch-up, completed-bar availability, deduplication and gaps, source/venue differences (Binance research vs OKX execution). Separate simulated and actual paper evidence, confidence and promotion. Freeze adaptation triggers, minimum evidence, hysteresis and recovery; compare static after costs. No operational policy publication.
- 09: freeze strategy/configuration, eligible universe rules, risk, execution, costs, evaluation period, effective sample and advancement criteria before collecting unseen evidence. Changes create new versions, not a reset of unfavourable results.

## 6. Efficiency and termination
Benchmark representative shards before large sweeps. Cache causal features and fold-independent simulations; do not cache stateful admissions as independent trades. Record every trial compactly, including rejected and unresolved. Use bounded workers and avoid nested oversubscription. Reuse accepted Rust capabilities only after numerical/semantic parity; preserve Python references. No new service or broad API exposure. If no candidate passes, record the negative result and stop promotion. Research ambitions remain 15–30% annual net return, Sharpe >1.5, drawdown <15%, 5–10 executed trades/day, +20bps primary stress and 1x initial gross cap; not guaranteed outcomes or forced targets.
