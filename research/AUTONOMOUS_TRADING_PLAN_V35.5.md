# v35.5 — Autonomous Trading Intelligence & Profitability

## Mission

Build an autonomous Paper trading system that discovers profitable opportunities, learns how to trade them, allocates capital efficiently and continuously improves risk-adjusted net returns. Optimise sustainable portfolio profitability after all costs, not trade frequency, win rate, gross returns or utilisation in isolation. Abstaining is a valid decision.

This is the sole active implementation plan. Start from the current codebase. Reuse working functionality and existing verified evidence; implement genuine gaps. Do not reconstruct historical plans or conduct a blanket audit. All twelve objectives below are required. Paper execution only; no automatic deployment, live trading activation or operator risk-setting changes. No macro expansion or new strategy families unless separately approved.

## Operating rules

- Use Beads as the durable work/ownership/evidence ledger. Create one parent per objective, with only actionable implementation leaves. Reuse relevant open tasks, close verified completed tasks, and mark redundant tasks superseded with a replacement link and reason. Never bulk-close unresolved defects or delete history. Preserve `bd remember`, existing hooks, profiles and reusable repository knowledge. Do not reset the database.
- Work autonomously on independent objectives in dependency order. Financial, risk and evidence correctness are P0; market-data and setup work can proceed independently. Routine UI LOW, ordinary backend MEDIUM, financial/statistical/risk/concurrency and complex integration HIGH. Use existing configured profiles; at most two children, no nested agents, one Cargo build owner. Do not redo agent setup or allowance probes.
- Read only relevant code and Beads evidence. Use RTK, bounded commands and compact summaries; retain large logs on disk. Reuse tests unless changed dependencies or contradictory evidence require rerunning. No parallel validators, allocators, simulators, shadow modes or duplicate services. Prefer additive compatible contracts and existing stores.
- Each objective has three distinct acceptance states: engineering (implementation and offline integration), deployed (operator-authorised runtime/browser verification), empirical (natural independent market evidence). Record each in Beads as verified, pending or blocked with evidence and next action. Check the top-level box only when all applicable states pass; explain any nonapplicable state. Pending empirical evidence does not prevent independent engineering. Never fabricate evidence or treat synthetic fixtures as profitable performance.
- Continue until actionable engineering is exhausted. Do not stop for routine progress updates. Report at functional boundaries or genuine blockers, at most six lines and 120 words: OBJECTIVE / DONE / TEST / NEXT / BLOCKED / PENDING. No daily narrative, giant matrices or per-assertion status reports. Final handoff: twelve objective states, remaining actions, deployment instructions and evidence references.

## Architecture and non-negotiable invariants

FeedHandlers owns exchange market acquisition; Insights owns derived features and setup events; Strategy owns evaluation; Scouts owns modeled experiments; AutoTrader owns decisions, allocation and reservation intent; Position Management owns authoritative orders, fills and financial ledger; Paper Exchange owns matching; Learning owns validation and versioned profile publication. UI reads internal projections. Preserve actual versus simulated populations, market source versus execution venue/account, strict versus exploratory mode, and immutable profile/version/parameter lineage. One authoritative writer per entity; atomic durable transitions and idempotent retries. Unknown, stale, partial and measured zero are distinct. Preserve saved layouts and operator controls.

## 1. [ ] Financial accuracy and canonical lifecycle (P0 / HIGH)

**Outcome:** Every position, fee, cash movement and portfolio return is independently reconcilable.

- Maintain distinct stable opportunity, episode, decision, reservation, order, fill and trade IDs; propagate immutable profile/version/hash, timestamps, source epoch/cursor, signed quantities, currency and partial-fill relationships through entry, protection, exit, restart and feedback. Legacy missing lineage stays unknown. Preserve backward-compatible readers and migrations.
- Reconcile cash, locked capital, open exposure, realized/unrealized P&L, entry/exit fees, rebates, FX and estimated close costs exactly once. Use authoritative execution receipts and executable side marks; isolate same-symbol trade lifecycles before aggregation. No inferred missing fees or double-counted spread. Atomic reservation release on cancel, reject, partial fill and closure.
- Use existing financial snapshot and independent reconciliation tools against the same pinned scope and complete source pages. Validate hashes, cursors, terminal coverage, source counts, fee/FX and mark provenance. Stream bounded pages; do not increase global response limits or silently truncate. Review disk/IO ceilings and fail closed on missing data.
- Compute net portfolio returns from reconciled equity/cash-flow-adjusted intervals, including idle periods; report net expectancy, payoff, profit factor, drawdown, Sharpe, Sortino and Calmar on comparable periods (7/30/90 days where supported, appropriate crypto annualisation). Never infer portfolio risk-adjusted returns from isolated trade averages.

**Acceptance:** deterministic long/short where supported, partial fills, multiple same-symbol lifecycles, fees/FX, cancellation, restart and ledger conservation tests; fresh independent PM/Paper reconciliation with zero unexplained differences within documented currency precision. Incomplete evidence produces unavailable metrics and blocks dependent promotion. Do not claim returns until reconciled.

## 2. [ ] Market intelligence and setup recognition (P1 / MEDIUM-HIGH)

**Outcome:** Recognise causal market setups and their development across timeframes.

- FeedHandlers exclusively retrieves exchange candles via native recent/history REST and live WebSocket where supported (OKX default for OKX instruments, Binance equivalents where relevant). Verify actual supported intervals, regional endpoints, history depth, pagination and rate limits. No direct browser exchange connection. Shared bounded asynchronous memory cache keyed by source/instrument/interval/range; coalesce requests and reference-count subscriptions, release after last consumer, retry/backoff, re-fetch on restart. No persistent general candle archive or indiscriminate bulk history. Preserve existing durable executable evidence and immutable experiment inputs needed for reproducibility.
- Support 5s/15s/1m/5m/15m/1h features, daily context and longer chart intervals. Derive unavailable short bars only from reliable compatible finer evidence; historical seconds may be unavailable. UTC event-time buckets, actual calendar months, developing versus closed bars, authoritative reconciliation, gaps and warmup. No silent venue substitution. Incremental OHLCV, ATR, VWAP, body/wicks, signed aggressor volume, flow acceleration, spread, depth, replenishment, absorption and price response; reuse existing rolling features. Historical candles alone cannot establish executable fills or book behavior.
- Initial causal hypotheses below are research seeds, not approved profitable thresholds. Reference windows exclude decision candle; ATR14 and median volume20 initially; partial bars use elapsed-time comparable volume. Mirror only for supported directions.

| Setup | Initial hypothesis and comparison |
|---|---|
| Compression breakout | Five contracting bars, mean true range/prior ATR <=0.7; break prior 20-bar high, TR/ATR >=1.5, volume >=2x median, signed flow >=0.30; compare breach, close, retest. |
| Sweep/reclaim | Breach prior 20-bar low by >=0.10 ATR, reclaim, lower wick >=60%; compare absorption/replenishment/flow confirmation; wick alone is not liquidity proof. |
| Impulse/pullback | Impulse >=2 ATR, retrace 20–50%, renewed directional flow; compare initial impulse, pullback, break of high and retest. |
| Engulfing reversal | Body encloses prior opposite body, ratio >=1.2, near causal support/VWAP (<=0.5 ATR); compare next-bar and flow confirmation. |
| Exhaustion/rejection | Prior extension >=2 ATR, rejection wick >=50%, declining price response to aggressive flow; compare opposing confirmation. |
| VWAP reclaim | Cross causal VWAP, compare close/hold/retest with directional flow; use existing coverage requirements. |
| Failed breakout/flow acceleration | Compare breach/re-entry and 5/15/60s flow acceleration against existing sweep and ordinary flow arms. |

- Bound research ranges: lookback 10–50, ATR expansion 1.2–3, volume 1.25–4x, flow 0.10–0.60, compression 3–15 bars, sweep wick 0.40–0.80 and penetration 0.05–0.50 ATR, impulse 1.5–4 ATR, retracement 10–65%, exhaustion wick 0.35–0.75, engulfing ratio 1–2, confirmation 0–3 bars. Pre-register expiry, invalidation, steps and search budget; no exhaustive Cartesian search. Prioritise sweep, compression, pullback.
- Version setup identity and immutable decision-time features; developing → triggered → confirmed → active → resolved, invalidated/expired as appropriate. Link underlying opportunity clusters across strategies/timeframes; preserve cooldown/reset semantics. Rejected trades do not erase setups. Publish material transitions through existing bounded routes; avoid globally increasing polling.

**Acceptance:** positive/negative/boundary/mirrored fixtures, causal replay, incremental/batch parity, duplicate/out-of-order/gap/restart tests, bounded cache and subscription lifecycle. Baseline strategy behavior unchanged when setup features disabled. Measure actual data coverage and market-event age; no lookahead or invented history.

## 3. [ ] Autonomous Learning and validation (P0 / HIGH)

**Outcome:** Qualified evidence changes actual subsequent trading decisions safely.

- Extend existing Learning profiles with exact setup context where supported, keeping symbol/strategy/direction/regime/horizon/version lineage. Distinguish setup strength, evidence confidence and capital confidence. Version candidate parameters, baseline, evidence membership, promotion/rejection/demotion and consumer decision. Use hierarchical fallback only when justified; no strict certificate fallback across contexts.
- Compare paired candidates against unchanged controls and abstention on net value per eligible opportunity and portfolio periods. Include nonfills, partials, costs, holding time and downside. Prevent overlapping horizons/variants and correlated signals from inflating independent sample counts. Pre-register candidate family, bounds, effective N, precision, dependence blocks and multiple-testing correction; use chronological rolling-origin evaluation and untouched holdout. Preserve existing strict certification requirements including complete source/cost/search lineage, at least 30 training-day clusters, five nonoverlapping OOS folds and 28-day untouched holdout under existing exact resolver rules. No missing days counted as observations. Use dependence-aware uncertainty and existing stationary bootstrap/SPA where applicable. Never weaken stricter existing requirements.
- Learn entry strength, timing, forecast horizon and supported filters; execution type, passive offset, lifetime and fallback; SL, TP, trailing activation/distance, breakeven, protection activation/giveback and holding duration. Each parameter needs its own traceable bounded evidence→candidate→validation→publication→consumer→outcome chain. Distinguish bootstrap, operator limit, learned-but-unused, consumed and safety override. Assess existing learning-rate/positive-rate gates; profitable low-hit-rate cases must not be excluded merely for win rate.
- Consume mature short horizons immediately, without waiting for the longest observation. Seconds for execution, minutes for entry/decay, 15–60m for protection/exit, hours for intraday holding, days for long strategies. Emerging evidence may inform bounded exploration; strict validation remains unchanged. Demote deteriorating profiles with bounded updates/hysteresis. Missing or rejected evidence leaves baseline intact.

**Acceptance:** composed production handlers prove positive fee/FX-complete evidence changes persisted optimizer/profile output and a subsequent Strategy/AutoTrader decision after restart; negative holdout, stale, mismatched, duplicate and incomplete evidence cannot. Verify each parameter consumer and natural accepted evidence separately. No claim of profitable edge until independent after-cost outcomes support it.

## 4. [ ] Evidence acquisition and Scouts (P0 / MEDIUM-HIGH)

**Outcome:** Every enabled strategy has useful evidence or an explicit actionable acquisition gap.

- Existing gap scheduler prioritises missing/stale/insufficient exact-context evidence by decision relevance, expected information gain, uncertainty, capacity and opportunity cost. Include daily strategies and quiet markets; avoid redundant correlated samples. Reuse existing Scout workers, paired replay and Paper execution, no new simulator. Persist request/attempt/assignment/outcome/disposition and source lineage; recover abandoned jobs, bound retries, expire stale versions, deduplicate and stop collection when sufficient including negative evidence.
- Compare baseline, immediate trigger, confirmed entry, pullback, retest, flow-confirmed and abstain arms on the same eligible opportunity. Delayed entry requires causal executable evidence; model queue/fill uncertainty and partial/missed fills, actual fees and FX. Separate Scout modeled capital from real Paper ledger. Preserve complete arm cash/position periods and source membership; no fabricated cash or fills.
- Evaluation horizons: 5–15s setups →15/30s,1/3m; 1m→1/3/5/15m; 5m→5/15/30/60m; 15m→15/30/60/120m; 1h→1/2/4/8h; longer strategy-specific daily horizons. These are observation horizons, not forced holds. Incomplete paths remain unavailable. Schedule replay on startup and coalesced newly accepted evidence rather than repeated unchanged polling.

**Acceptance:** real assignment→worker→durable outcome→Learning disposition→effective coverage/gap change, restart and failure recovery; all worker populations accounted for including timeout/partial coverage. Show natural accepted gains separately from raw activity. No strategy silently starved of acquisition.

## 5. [ ] Entry and opportunity optimisation (P0 / HIGH)

**Outcome:** Select profitable opportunities at the right time, including choosing not to trade.

- Integrate setup context into existing Momentum (breakout/pullback), Trade Flow (acceleration/compression), Order Book (sweep/replenishment), Absorption (exhaustion/reversal), Range Mean Reversion (failed breakout/rejection), VWAP (reclaim/continuation). Retain ordinary control arms and daily strategy contracts. No new strategy family initially.
- Rank by conservative expected net value per original opportunity, probability of execution, decay, holding/capital time and marginal portfolio risk. Do not double-count costs or fill probability. Calibrate forecasts against subsequent outcomes and simple baselines; strength is not expected return. Revalidate fresh source, setup validity and remaining edge at submission; expired or unsupported opportunities abstain.
- Compare strength thresholds including existing 0.300 boundary, timing, confirmation, filters and forecast horizons. Distinguish recomputed signal from fixed-direction gate replay. Quantify opportunities gained/missed, costs and losses avoided. Preserve episode identity and existing cooldown; empirically evaluate reset/cooldown rather than arbitrary increases. Prevent repeated unchanged exploration.

**Acceptance:** detector→Strategy→AutoTrader production decision positive/negative paths, stale/expired/mismatched rejection, exact learned parameter consumption, concurrent reservation and emergency exit priority. Paired independent after-cost comparison with baseline and abstention; no forced increase in frequency.

## 6. [ ] Execution optimisation (P0 / HIGH)

**Outcome:** Choose the order policy with best expected net outcome, not highest fill rate or lowest fee alone.

- Learn post-only versus IOC per opportunity, passive offset, wait duration, expiry/fallback, fill probability, partials, adverse selection and signal decay. Compare same eligible cohort including missed profitable trades, avoided losses, reservation time and execution uncertainty. Market touch is not a fill. Distinguish modeled versus observed execution. Reuse existing supported VWAP/TWAP policies where appropriate.
- Revalidate resting maker orders during configured lifetime against original opportunity, strength, flow, VWAP, regime and net edge; cancel invalidated orders with reason. Handle partial fills, cancellation races, stale quotes, reconnect and rate limits. Preserve immutable policy and terminal feedback for fills and nonfills. No mandatory post-only preference merely to save fees.
- Emergency protective IOC exits always take priority; no learned policy delays or weakens them. Passive stop-loss optimisation is not in scope. Measure signal-to-order latency separately from transport/fill delay; collect post-trigger adverse movement at 100ms/500ms/1s/5s where authoritative observations exist.

**Acceptance:** production order selection consumes validated parameters; deterministic fill/miss/partial/cancel/fallback/restart cases and feedback change later decisions. Compare net per opportunity after fees and slippage, with uncertainty. No risk bypass or emergency latency regression.

## 7. [ ] Exit optimisation and excursions (P0 / HIGH)

**Outcome:** Capture more of profitable moves, reduce avoidable losses and learn when to exit.

- Profile-owned SL/TP, trailing activation/distance, breakeven, profit protection/giveback and maximum hold; global settings are hard limits, not universal learned distances. Evaluate volatility-adjusted barriers and setup-specific holding. Net protection must cover actual entry and estimated exit costs (including the potential 0.15% activation versus 0.18% round-trip discrepancy); never describe gross gain as protected net profit.
- All open and closed trades expose live/final MFE, MAE, net return and R using immutable initial monetary risk; missing risk remains unavailable. Use executable bid for long/ask for short, actual entry basis, partial fills and complete fee/FX lineage. Preserve extrema times, original during-trade path, realized result and giveback. Extended post-exit observations continue independently, show live Ext MFE/MAE, missed profit and avoided loss; freeze original realized metrics. Keep hypothetical costs separate from actual ledger.
- Shared bounded asynchronous path acquisition and durable restart-safe evidence. Capture execution checkpoints 100ms/500ms/1s/5s where available, then 30s/1/5/10/15/30/60m and strategy-specific longer horizons up to 30 days; use appropriate cadence and extrema, record gaps/coverage and no fabricated backfill. Deliver completed shorter horizons immediately, deduplicate revisions, retain longer observation progress. Recover historical evidence only from authoritative sources.
- Compare paired alternative exits on causal executable paths with realistic costs, holdout and risk-adjusted net scoring. Preserve original trade outcome; counterfactual improvement is not realized profit. Validate candidate selection and subsequent consumption for each exit parameter.

**Acceptance:** full trade→path→Learning→optimizer→subsequent decision lifecycle including restart and negative evidence; coverage census of all trades, missing reasons, early horizon delivery, accelerated representative concurrent 30-day sample-volume persistence benchmark (disk growth, write rate, memory, read latency, restart). No need to wait 30 calendar days for engineering tests; natural coverage separate.

## 8. [ ] Adaptive capital allocation and risk (P0 / HIGH)

**Outcome:** Deploy eligible capital where expected risk-adjusted net value is greatest.

- Reuse shared pool, existing progressive sizing and portfolio covariance/rho. No fixed strategy budgets, arbitrary maturity tiers or new allocator. Permit small justified exploratory Paper allocations from outset within configured ceiling and all hard limits; strict trading requires full exact certification. Increase or reduce continuously from net expectancy, uncertainty, independent effective samples, real observed-day clusters, freshness, execution quality, downside/drawdown and regime. Win rate, payoff and profit factor describe one distribution; do not double count. Calendar uptime alone never increases confidence.
- Compete across symbols, strategies, setups and holding horizons; account for marginal correlation, capital time, concentration, reservations and liquidity. Align return periods, use conservative correlation when sparse; no invented missing periods. Preserve operator exposure, loss, position-count, leverage, collateral and operational limits. No forced utilisation or leverage increase. Validate venue-supported directions and leverage; actual OKX spot margin borrowing/repayment or leveraged execution requires explicit scope and venue/collateral verification before activation; do not equate constraints with support.
- Check small-sample uncertainty, truncation, zero-return weighting and incomplete-evidence uplift; repair confirmed defects. Preserve accumulated evidence across restart and shrink/suspend deteriorating allocations.

**Acceptance:** deterministic profitable versus high-win losing cases, negative degradation, stale/invalid evidence, missing-day/downtime, aligned/sparse correlation, simultaneous reservations and capital conservation. Natural net portfolio return and capital efficiency measured against matched control; no unjustified risk increase.

## 9. [ ] Strategy effectiveness (P0 / MEDIUM-HIGH)

**Outcome:** Every enabled strategy is operationally reachable, evidence-aware and able to trade when justified.

- Cover all registered live, daily and dated-carry strategies and supported directions, symbols, regimes and horizons. Preserve daily long-only and required BTC regime gates only where applicable. Evaluate 15m/1h/4h/daily variants where supported, without inventing new strategy families. Verify evaluator-positive cases and full downstream strict/exploratory eligibility separately. Quantify actual gate denominators, first blocker and threshold shortfall; distinguish missing evidence, restrictive settings, genuine lack of edge and broken ingestion.
- Test bullish/bearish/sideways/volatile/quiet historical windows where source data supports them. Do not substitute a single timestamp for replay. Ensure each enabled strategy has qualified evidence or gap/acquisition plan. Dated-carry expiry/settlement and runtime gate must be verified. No threshold relaxation to manufacture trades.

**Acceptance:** positive and negative evaluator boundaries and production strict certificate→allocation→reservation→Paper/PM fill→protection→exit→reconciliation→Learning→restart chain; natural strict/exploratory activity or explicit evidence-based abstention. All strategy populations and unsupported cases accounted for.

## 10. [ ] Visual intelligence and operator controls (P2 / LOW; backend MEDIUM)

**Outcome:** Operator can understand current opportunities, decisions, financial results and Learning without guessing.

- Reuse existing React dashboard and shared UI platform. Preserve saved drag/drop/resize layouts and independent multiple instances. Dense responsive dark views, model.ts owns state/lifecycle, TSX presentation; no fixed-size assumptions or trading semantics in generic UI components. Suspend hidden subscriptions, coalesce rapid filter changes, bounded pagination, reconnect and clear stale/partial/error states. No direct exchange access.
- Complete functional widgets: Controls & Safety (operator limits, status, manual actions); Decision Funnel (actual distinct event/episode/reservation/order counts, gate values, heatmap drilldown); Orders & Positions (open/closed/Scout separate, fills, times, protection, net/R/MFE/MAE and extended progress); Execution Quality (policy, costs, fills/misses/latency); Portfolio & Reconciliation (cash, exposure, net equity, fees, coverage); Capital Allocation (confidence, correlation, reservations, reasons); Strategy Performance (net risk-adjusted metrics and learned exit policies); Learning & Evidence Acquisition (raw/effective counts, requests, accepted gains, profile history); Excursions (continuous entry→exit→extended replay, extrema, giveback, what-if provenance). Filter by supported source/venue/account/symbol/strategy/profile/direction/regime/horizon/mode; disclose unsupported dimensions and noncomparable denominators. Never merge Scout simulated profits into portfolio.
- General per-symbol candlestick view with independently selectable interval (5s/15s/1m/5m/15m/1h/4h/1D/1W/1M where available) and span (minutes to full available history), zoom/pan, older-page retrieval, volume and OHLCV tooltip, developing/closed/gaps. Shared FeedHandler cache and live subscription. Optional VWAP, setup formation/confirmation/invalidation and actual versus modeled markers.
- Click any open/closed trade to open the same chart scoped to canonical trade ID and correct market source/instrument, preserving originating filters/back navigation and saved layout. Auto-fit entry→now or entry→exit plus surrounding context (default 30 available candles before/after; extend while active), choose suitable interval, reset-to-trade. Show actual partial fills, decision times, original and changed SL/TP, extrema and extended observations at authoritative timestamps; no snapping/inferred ordering. Toggle overlays; show strategy, net return, R, exit reason and coverage. Candle context is not proof of executable alternative fills.

**Acceptance:** model/view tests, independent widget instances, pagination/reconnect and missing states, browser traffic internal only, responsive visual and operator verification after manual deployment. Resolve build-output permission blockers without changing permissions or deleting user data without approval.

## 11. [ ] Performance, resilience and observability (P0 / MEDIUM-HIGH)

**Outcome:** Intelligence never compromises trading-critical responsiveness or reliability.

- Keep analytics, history retrieval, Learning and telemetry off critical paths; bounded queues, cache, storage and concurrency, explicit backpressure and drop/gap metrics. Never silently discard authoritative execution/evidence. Measure release-build representative hardware baseline and workload; separate raw market ingress, market-event age, precomputed signal→order payload, transport and fill latency.
- Existing internal signal-to-order targets p50/p95/p99 <=2/5/10ms; emergency IOC internal p99 <=2ms; sustained >=100 signals/s and burst/soak with up to 5,000 Scouts. Record p99.9, queue depth, memory, CPU, disk, storage growth and recovery; preserve stricter configured limits. Measure rejected paths and emergency exit under load. No invented benchmark pass; define numeric persistence budgets from representative hardware/workload before acceptance.
- Grafana per-symbol feed age, gaps, reconnects, subscriptions, worker heartbeat/decision/error, Learning backlog, evidence delivery, queue latency and resource health. Verify durable-before-publication, bounded retries, restart, duplicate/out-of-order events, stale epochs, outages and partial fanout. Reuse existing diagnostics; compact server projections rather than oversized routine payloads.

**Acceptance:** deterministic burst/soak and restart tests, accelerated storage-volume benchmark, measured release performance and deployed health/latency after approval. No material regression or unresolved critical resource exhaustion.

## 12. [ ] End-to-end autonomy and measurable profitability (P0 / HIGH)

**Outcome:** The entire system demonstrably learns and improves, with honest evidence of financial results.

- Freeze reproducible control: code/profile versions, risk settings, capital, fees, execution assumptions, market periods, data hashes and baseline metrics. Use paired experiments and ablations to isolate setup, entry, execution, exit and allocation contributions. Preserve point-in-time chronology, independent holdout, realistic costs, complete portfolio intervals and dependence-aware confidence. No hindsight selection or promotion from UI research.
- Integrate production paths: market ingestion→setup→Strategy→Scout/Learning→validated profile→AutoTrader decision→reservation→Paper/PM execution→protection/exit→reconciliation→feedback→next decision. Positive and negative cases, restart and idempotency, concurrent reservations, emergency priority, stale/missing inputs and rollback. Reuse constituent evidence; run cumulative affected suites and independent review for financial/statistical/risk changes.
- Engineering acceptance requires working functionality and deterministic tests, not profitable synthetic data. Operator deploys manually; then collect fresh pinned financial, runtime, browser and natural evidence. Compare matched baseline and candidate on net expectancy per opportunity/trade, net return on deployed and total eligible capital, profit factor, Sharpe/Sortino/Calmar, drawdown, MFE capture/giveback, costs, fill/miss rate, evidence acquisition time and idle capital. Report uncertainty, effective N, coverage and excluded populations. No promised return percentage. Promote only when positive incremental after-cost value and existing validation/risk requirements are satisfied; otherwise retain baseline or abstain. Negative research results are valid, not a reason to force deployment.

**Acceptance:** all applicable engineering and deployed gates above verified; natural outcomes demonstrate accepted Learning gains and subsequent decision changes, independent reconciliation and supported incremental net benefit without unacceptable drawdown/latency regression. If evidence is insufficient or negative, report empirical acceptance pending or failed and continue bounded acquisition, not fabricated success.

## Start and handoff

1. Reconcile active Beads ownership once, create twelve objective parents and link only relevant unresolved work. Keep completed evidence and reusable knowledge. No destructive reset.
2. Establish compact current baseline from existing evidence; investigate only actionable gaps. Prioritise finance, Learning, execution and risk defects; start independent market intelligence and chart work concurrently. No blanket prerequisite across unrelated objectives.
3. Implement, test and record concise evidence per functional slice. Continue independent work while deployment/natural gates wait. Do not expand this plan into hundreds of assertions.
4. When engineering is ready, provide one concise deployment handoff and the exact pending runtime/empirical checks. Do not deploy yourself.

The objective is an effective autonomous trading system, not a completed documentation exercise.
