# QEPR v1.1 — Master Research and Implementation Specification

## Revision authority — 13 December 2026

This v1.1 suite preserves the original research contracts except where explicitly amended. Read QEPRv1.1_E.md first for current gates, dependencies and execution checkpoint. Its explicit amendments supersede stale sequencing/status statements; A owns mathematics, B data, C inference, D allocation, and the master owns scope. Unresolved conflicts block only the affected experiment. Numerical defaults require pre-run freeze; no retrospective threshold changes. V35.5 final acceptance and revision are pending verification, not assumed. No production changes, policy publication, deployment, live trading or push are authorised by this revision. WSL-first isolated research; use agents only for demonstrated gaps. Resume at Step 19 after engineering freeze and user execution approval.


## 1. Programme mandate

Establish Quantitative Edge & Portfolio Research (QEPR) as a persistent research programme within the existing trading platform.

QEPR supersedes V13 as the programme name but retains all existing V13 artefacts, version identifiers, research results and provenance.

The objective is to discover, validate, combine and continuously evaluate independent sources of cryptocurrency trading returns, maximising sustainable net returns on total portfolio capital while controlling downside risk.

QEPR is not a replacement trading platform, execution service, Learning service or AutoTrader implementation.

### Research ambitions

- Annualised net portfolio return: 15–30%.
- Annualised Sharpe ratio: greater than 1.5.
- Maximum portfolio drawdown: below 15%.
- Portfolio trading frequency: approximately 5–10 trades per day.
- Additional transaction-cost resilience: 20–50 basis points per round trip.
- Typical planned holding periods: 4 hours to 14 days.
- Support longer-duration strategies where evidence justifies them.
- Allow protective exits before the planned holding period.
- Initially evaluate portfolios without leverage, using maximum gross exposure of 1× capital.

These are research ambitions, not guaranteed outcomes or mandatory optimisation constraints.

Do not manufacture trading frequency, introduce leverage to compensate for weak returns, or optimise retrospectively to achieve these targets.

---

## 2. Existing environment

### Repository

`/home/ronnie/dev/sbe_ts`

Existing Rust/React trading platform incorporating:

- Insights
- Strategy
- Learning
- Scouting
- AutoTrader
- Position Management
- Paper Exchange
- Market data feed handlers

V35.5 is a separate operational engineering programme currently addressing execution correctness, accounting, persistence performance, evidence lineage and operational acceptance.

Do not interfere with V35.5.

### Research environment

`/home/ronnie/btc_backtest`

Existing Python environment:

- Python 3.12.3
- NumPy 2.5.5
- Numba 0.68.1
- LLVMlite 0.50.0

Existing Rust backtest crate:

`/home/ronnie/dev/sbe_ts/src/rust/backtest`

The crate already provides historical candle validation, aggregation and production detector replay.

Preserve the Python implementation as a numerical reference. Migrate computationally expensive components to Rust only when justified by measurable performance, maintainability or integration benefits.

### Reproducibility checkpoint

`/home/ronnie/qepr_handover`

Contains:

- `python_sources.sha256`
- `research_data.sha256`
- `python_sources.tar.gz`
- `rust_backtest.tar.gz`
- `requirements.txt`
- `repository_state.txt`
- `hardware.txt`

The checkpoint contains 59 Python source checksums and 624 research data/output checksums.

Verify archive integrity and checksums before relying on this checkpoint.

The Rust backtest crate was untracked at the time of inventory. Protect and appropriately version its source without committing build outputs, temporary backups or large historical datasets.

Do not stage or commit unrelated V35.5 changes.

---

## 3. Programme management

Use Beads as the persistent programme management system.

Create a QEPR parent epic and dependent work packages QEPR-00 through QEPR-10.

Each package must contain:

- Objective and research hypothesis.
- Existing implementation and evidence.
- Dependencies.
- Implementation tasks.
- Required artefacts.
- Acceptance criteria.
- Rejection criteria.
- Known limitations.
- Validation commands.
- Current status.
- Remaining blockers.

Use `bd remember` for reusable architectural discoveries, confirmed source locations, execution commands and methodological decisions.

Maintain a durable programme specification and progress ledger within an appropriate repository research directory.

At the beginning of each session:

1. Read the programme specification.
2. Inspect the active Beads work package.
3. Recover the last validated checkpoint.
4. Confirm dependencies and working-tree state.
5. Resume the next incomplete task.

Do not repeatedly rediscover previously confirmed architecture.

Keep research execution isolated from concurrent V35.5 work. Prefer an isolated research worktree or equivalent arrangement after inspecting repository dependencies and uncommitted changes.

Do not automatically deploy, publish Learning policies, enable live trading or push changes remotely.

---

## 4. Existing V13 research baseline

Preserve the following historical findings as exploratory evidence.

### Historical data

Primary enriched dataset:

`~/btc_backtest/v132_btcusdt_15m.csv`

- 280,906 validated 15-minute BTCUSDT candles.
- 22 identified data gaps.
- 278 missing candles.
- 280,893 candles with valid signed trade flow.
- 13 zero-volume candles.

Derived timeframes:

| Timeframe | Candle count |
|---|---:|
| 15m | 280,906 |
| 30m | 140,450 |
| 1h | 70,218 |
| 2h | 35,099 |
| 4h | 17,535 |
| 12h | 5,834 |
| 1d | 2,907 |

Only complete, contiguous timeframe buckets are eligible.

### Detector replay

`~/btc_backtest/v132_readiness`

Existing production detector replay generated approximately 955,069 events with zero warmup.

Production detector replay should remain the authoritative starting point for supported pattern definitions.

Verify causal prefix invariance, including zero-warmup replay.

Do not introduce retrospective pattern recognition.

### Feature extraction

`v135_features.py`

`v135_results/features.npz`

`v135_results/metadata.json`

Existing features include:

- Historical returns across multiple horizons.
- SMA distances and slopes.
- ATR.
- RSI.
- Relative volume.
- Signed trade flow.
- Realised volatility.
- Candle body and wick geometry.
- Native pattern stop, target and boundary geometry.
- Detector confirmation and decision timestamps.

Existing feature rows: approximately 955,069.

Verify that all features are available at the actual decision timestamp.

Raw next-entry prices and realised entry geometry must not become pre-entry predictors.

### Context and confluence

- `v136_context.py`
- `v137_confluence.py`
- `v138_compression.py`

Existing research includes trend, volatility, volume, momentum, flow, session, weekday and cross-detector confluence contexts.

Compression breakouts include NR4 and NR7 with confirmation windows and alternative breakout buffers.

Treat context and confluence relationships as hypotheses requiring validation, not established trading rules.

### Execution simulation

- `v139_engine.py`
- `v139_screen.py`

Existing simulation supports:

- Long and short directional returns.
- Fixed holding periods.
- Percentage and ATR stops.
- Native pattern stops and targets.
- Risk/reward targets.
- Trailing stops.
- Breakeven rules.
- Fees, slippage and illustrative short financing.
- Conservative stop-first treatment of ambiguous intrabar events.
- Gap handling.
- Non-overlapping strategy execution.

Existing indicative costs:

- Entry fee: 8 basis points.
- Exit fee: 10 basis points.
- Slippage: 2 basis points per side.
- Illustrative short financing: 5 basis points per day.

These assumptions require venue-specific verification. Do not interpret candle-open fills as evidence of achievable maker execution.

### Candidate screening

`v139c_results/candidates.csv`

Existing screening results:

- Approximately 289.5 million execution simulations.
- Approximately 2.49 million context/configuration tests.
- 5,549 retained candidate configurations.
- 132 distinct detector/timeframe/direction groups.

Candidate tiers were based on sample count, expectancy and profit factor.

These candidates were selected using historical evidence spanning the research period and are therefore exploratory.

They must not be treated as an independently validated strategy universe.

### Portfolio experiments

`v139d_results`

Previous experiments evaluated:

- Annual profit.
- Capital efficiency.
- Trading frequency.
- Shorter holding periods.
- Bearish strategies.
- Overlapping directional entries.

The strongest apparent fixed-notional portfolios exhibited substantial simultaneous exposure and directional concentration.

The historical annual-profit portfolio was approximately 96% long by average directional position count after exact-entry deduplication.

Previous portfolio return proxies based on peak historical position counts are not substitutes for a fully conserved shared-capital portfolio simulation.

### Matched-control research

`v139e_results`

Existing results:

- Strict matched-control survivors: 559.
- Relaxed matched-control survivors: 1,384.
- Intersection: 338.
- Positive neighbouring support: 190.
- Strong neighbouring support: 104.
- Parameterised trade ledger: 1,306,597 trades.
- Paired observations: 161,625.

Relevant files:

- `v139e_matched.py`
- `v139e_paired_build.py`
- `v139e_paired.py`
- `v139e_robustness.py`
- `v139e_parameters/trades.csv`
- `v139e_results/matched_both.csv`
- `v139e_results/paired_observations.csv`

All four paired-export summary reconciliation checks previously passed.

Statistical confidence analysis and robust chronological selection remain outstanding.

Do not overwrite these results.

---

## 5. Mandatory methodological corrections

Address the following before treating V13 findings as validated.

### Selection bias

The existing retained candidates were selected after inspecting historical outcomes.

Reconstruct candidate selection from the original predeclared search space using training-only evidence.

Do not restrict historical walk-forward research to the 338 or 5,549 full-history survivors.

If complete reconstruction is impossible, label the resulting experiment exploratory and quantify the missing search coverage.

### Matched-control sampling

Existing controls use five randomly sampled comparison entries per matched observation.

Improve the methodology by:

- Using deterministic control sampling.
- Using common control draws across comparable configurations.
- Enforcing the same contiguous data segment.
- Excluding the actual event.
- Preserving causal feature availability.
- Recording control reuse and overlap.
- Testing sensitivity to control counts, including 5, 20 and 50 where sufficient controls exist.
- Reporting inadequate control coverage explicitly.

Do not silently relax matching criteria to obtain positive results.

### Risk geometry

Existing matched controls transfer the actual trade's percentage risk geometry to comparison entries.

Maintain this benchmark but add:

1. Matched market entry with independently calculated risk parameters.
2. Matched entry with equivalent transferred risk geometry.
3. Unfiltered detector entry.
4. Appropriate passive or directional market exposure benchmark.

Distinguish signal edge from exit-policy edge and general market drift.

### Temporal dependence

Account for:

- Overlapping holding periods.
- Shared market movements.
- Reused controls.
- Correlated strategy configurations.
- Clustered volatility.
- Serial dependence.

Do not assume individual trades are independent observations.

### Boundary leakage

Training outcomes must be completely resolved before the evaluation cutoff.

Purge training observations whose outcome intervals overlap evaluation periods.

Use an embargo where required by feature, label or holding-period dependencies.

Do not assign observations solely by entry year when their outcomes cross evaluation boundaries.

### Missing data

The existing complete-future-horizon eligibility filter uses retrospective knowledge of data continuity.

Distinguish:

- Information available when the decision was made.
- Subsequent missing observations.
- Unresolved outcomes.
- Conservative gap-exit assumptions.

Do not silently remove losing or inconvenient trades because subsequent data is unavailable.

### Execution realism

OHLCV candles cannot establish:

- Queue position.
- Maker fill probability.
- Historical bid/ask spread.
- Order-book depth.
- Exact intrabar execution ordering.
- Available borrow.
- Historical financing rates.

Model uncertainty explicitly and obtain richer data where necessary.

### Multiple testing

Account for the original research search space, not merely the final survivors.

Retain rejected candidates and experiment lineage.

Do not interpret nominal confidence intervals as selection-adjusted proof of edge.

### Duplicate strategies

Identify exact duplicate trade sequences and economically equivalent configurations.

Distinguish:

- Exact trade identity.
- Statistical return similarity.
- Shared directional exposure.
- Authoritative causal opportunity identity.

Do not fabricate authoritative cross-detector causal roots.

V35.5 currently has unresolved producer-owned causal lineage requirements. QEPR statistical clustering must remain separate from those operational identities.

---

## 6. Architecture reuse requirements

Inspect existing capabilities before implementing replacements.

### Learning

`src/rust/learning/src/walk_forward_statistics.rs`

Existing functions include:

- Stationary bootstrap.
- Bootstrap lower confidence bounds.
- Effective sample clustering.
- Out-of-sample inference.
- Hansen's SPA test.
- Daily portfolio return validation.

`src/rust/learning/src/walk_forward_coverage.rs`

Existing capabilities include source lineage, evidence completeness, search coverage and cost provenance.

`src/rust/learning/src/scout_replay.rs`

Existing capabilities include:

- Paired return streams.
- Counterfactual evaluation.
- Shared-capital cash ledgers.
- Daily portfolio returns.
- Rolling-origin folds.
- Training-only candidate selection.
- Holdout certification.

`src/rust/learning/src/scout_replay_config.rs`

Existing replay configuration and deterministic configuration hashing.

### Position Management

`src/rust/position_management/src/positions/portfolio_risk_metrics.rs`

Existing portfolio risk measurement, drawdown, rolling metrics, Newey-West variance and confidence calculations.

### AutoTrader

`src/rust/auto_trader/src/auto_trader/hedging/portfolio_hedge_risk.rs`

Existing signed exposure-shock proxy, correlation matrix validation and conservative exposure handling; not full volatility covariance.

`src/rust/auto_trader/src/auto_trader/hedging/portfolio_hedge_selection.rs`

Existing hedge selection integration.

### Insights

`src/rust/insights/src/feeds/rolling_volatility.rs`

Existing short-horizon realised volatility calculations.

### Reuse assessment

For every relevant capability classify it as:

- Reusable unchanged.
- Reusable through an adapter.
- Reusable through a small pure-function extraction.
- Requires research-specific implementation.
- Incompatible with historical data.
- Not yet verified.

Many functions are private or restricted to their parent modules.

Do not broadly expose internal APIs or weaken operational evidence requirements merely to make historical research easier.

Historical research must never be represented as live operational evidence.

---

## 7. Existing strategy universe

Include the 18 identified production strategy modules in the research inventory.

Verify actual registration, enabled status, parameter contracts and required data.

### Daily and longer-horizon strategies

- Donchian 10 BTC200.
- Donchian 20 BTC200.
- Donchian 20 BTC200 hold3.
- Donchian 20 SMA200.
- Donchian 55 BTC200.
- Relative strength 90 SMA200.
- Risk-adjusted monthly momentum.
- Risk-adjusted trend portfolio.
- RSI2 oversold rebound.
- Trend 50/200.
- Trend sleeves BTC200.

### Live strategies

- Absorption pressure.
- Momentum.
- Order-book imbalance.
- Range mean reversion.
- Trade flow.
- VWAP dislocation.

### Carry

- Dated futures carry.

Do not attempt to validate order-book or sub-minute strategies using 15-minute OHLCV proxies and claim equivalence.

Classify strategies by required historical data and execution capabilities.

### Previous research

Review existing research under:

`research/autotrader/`

Especially:

- `spot_all_strategy_portfolio.py`
- `daily_candidate_screen.py`
- `btc_eth_pair_reversion_screen.py`
- `vol_managed_momentum_screen.py`
- `funding_cross_section_replay.py`
- `spot_cross_venue_probe.py`
- `spot_point_in_time_weekly.py`
- `point_in_time_low_volatility_screen.py`
- `spot_regime_conditional_check.py`
- `spot_strategy_ensemble.py`
- `risk_adjusted_momentum_rotation.py`
- `spot_perp_carry_replay.py`
- `passive_mm_public_backtest.py`
- `replay.py`

Also review:

`scripts/diagnostics/walk_forward_validation.py`

Recover existing results, assumptions, failed experiments and useful reusable implementations.

Do not repeat research simply because its results are not immediately visible.

---

# 8. Research work packages

## QEPR-00 — Research integrity and reproducibility

### Objective

Establish a trustworthy, reproducible foundation.

### Implementation

- Verify handover archive integrity and manifests.
- Reconcile all baseline counts.
- Record repository and research source revisions.
- Verify historical data continuity and anomalies.
- Validate detector prefix invariance.
- Audit feature availability.
- Audit execution simulation.
- Correct matched-control limitations.
- Establish experiment configuration hashes.
- Establish a persistent research experiment registry.
- Inventory all existing reusable platform capabilities.
- Protect the Rust backtest source.

### Required outputs

- Baseline reconciliation report.
- Dataset manifest.
- Source manifest.
- Research capability matrix.
- Strategy inventory.
- Methodological risk register.
- Reproducible execution instructions.
- Corrected matched-control experiment.

### Acceptance

- No unexplained baseline discrepancies.
- No unresolved known lookahead in accepted experiments.
- Deterministic results under identical inputs.
- Explicit treatment of missing data.
- Historical results preserved.
- No production changes.

---

## QEPR-01 — Statistical edge validation

### Objective

Determine whether candidate strategies possess credible net expectancy beyond market drift, random entry and parameter selection effects.

### Implementation

Calculate:

- Net expectancy.
- Profit factor.
- Win rate.
- Average win and loss.
- Return distribution.
- Downside tail behaviour.
- Trade duration.
- Capital consumption.
- Matched-control uplift.
- Effective sample size.
- Confidence intervals.
- Parameter neighbourhood stability.

Use dependence-aware bootstrap methods with sensitivity to expected block lengths of 7, 14 and 30 calendar days.

Increase bootstrap repetitions according to required confidence resolution and multiple-testing adjustment.

Evaluate existing Hansen SPA functionality for suitable aligned candidate-return matrices.

Investigate Deflated Sharpe and Probability of Backtest Overfitting where their assumptions and available trial history permit.

Do not apply these metrics mechanically when the required inputs are incomplete.

### Duplicate detection

Generate deterministic fingerprints of entry, exit, direction, asset and economic return sequences.

Identify:

- Exact duplicates.
- Near-duplicate parameter configurations.
- Highly overlapping entries.
- Similar daily return streams.
- Redundant detector families.

Preserve duplicate membership and lineage rather than deleting evidence.

### Negative controls

Include:

- Matched random entries.
- Direction-inverted signals.
- Delayed signals.
- Randomised signals within appropriate market segments.
- Placebo features.
- Appropriate passive exposure benchmarks.

### Acceptance

A candidate may advance as a research hypothesis only when:

- Its evidence is causally valid.
- Net expectancy is positive under the declared base-cost model.
- Its uncertainty and effective sample size are reported.
- Its performance is not explained solely by an obvious benchmark.
- Parameter and cost sensitivity are understood.
- Multiple-testing limitations are explicitly recorded.

Full-history statistical results remain exploratory until chronological validation.

---

## QEPR-02 — Chronological walk-forward research

### Objective

Determine whether strategies selected using past information remain profitable in subsequent periods.

### Implementation

Reconstruct training-only selection.

Evaluate expanding-window folds such as:

| Training | Evaluation |
|---|---|
| 2019–2021 | 2022 |
| 2019–2022 | 2023 |
| 2019–2023 | 2024 |
| 2019–2024 | 2025 |
| 2019–2025 | 2026 available period |

Evaluate rolling training windows of 12, 24 and 36 months.

These historical periods have already been examined during V13 research. They are retrospective walk-forward evidence, not genuinely untouched forward evidence.

Freeze selection rules before running the reconstructed experiment.

Use nested chronological validation when tuning selection parameters.

Purge overlapping outcomes and apply appropriate embargoes.

### Candidate selection

Evaluate training-only measures of:

- Net profitability.
- Confidence and robustness.
- Capital efficiency.
- Diversification contribution.
- Trading frequency.

Initial proposed research weighting:

- Net profitability: 30%.
- Robustness: 25%.
- Capital efficiency: 20%.
- Diversification: 20%.
- Frequency: 5%.

Treat these weights as a predeclared research hypothesis. Compare against simpler selection rules and do not optimise weights on evaluation outcomes.

### Required outputs

- Fold definitions.
- Training candidate census.
- Selection decisions.
- Rejected candidates.
- Evaluation trade ledgers.
- Daily marked portfolio returns.
- Per-fold results.
- Aggregate out-of-sample results.
- Selection stability.
- Benchmark comparisons.

### Acceptance

- No evaluation information used in training selection.
- All folds reproducible.
- Positive aggregate net out-of-sample expectancy required for advancement.
- No unexplained concentration of profitability in a single fold.
- Performance deterioration and uncertainty reported.
- No claim of untouched validation for previously examined history.

If no candidate passes, record that result and stop promotion.

---

## QEPR-03 — Market regime intelligence

### Objective

Determine whether market conditions predict changes in strategy expectancy.

### Research dimensions

- Trend direction and strength.
- Realised volatility.
- Volatility expansion and contraction.
- Liquidity.
- Trading volume.
- Directional trade flow.
- Market breadth.
- Cross-asset correlation.
- Market drawdown.
- Funding and basis where supported.
- Session and calendar effects.

Evaluate causal trailing horizons including 24 hours, 7 days, 30 days and 90 days.

Compare simple transparent regimes against more sophisticated methods only where justified.

Potential regime classifications:

- Trending bullish.
- Trending bearish.
- Sideways.
- Volatility expansion.
- Volatility contraction.
- Liquidity stress.
- Market-wide risk-off.

### Requirements

Regime labels must use only information available at decision time.

Do not classify regimes retrospectively using future highs, lows or returns.

Evaluate transition behaviour, classification uncertainty and regime persistence.

### Acceptance

A regime-conditioned strategy must demonstrate incremental chronological out-of-sample benefit relative to its unconditional version after accounting for:

- Reduced sample size.
- Additional turnover.
- Missed opportunities.
- Classification delay.
- Multiple testing.

Reject regime filters that merely improve full-history backtests.

---

## QEPR-04 — Multi-asset research and selection

### Objective

Identify cryptocurrency assets that contribute genuine opportunity and diversification.

Foundational acquisition, replay and causal features are owned by QEPR-00; formal asset selection remains here.

### Initial research universe

Investigate:

- BTC
- ETH
- SOL
- BNB
- XRP
- ADA
- DOGE
- LINK
- AVAX
- LTC

This is an initial candidate universe, not a permanently fixed asset list.

### Data requirements

Establish point-in-time:

- Listing availability.
- Trading history.
- Liquidity.
- Trading volume.
- Fee schedules.
- Venue availability.
- Borrow and short availability.
- Funding where relevant.
- Delisting and inactive asset treatment.

Avoid survivorship bias.

Do not require all assets to exist throughout the BTC research period.

Use appropriate listing-age and minimum-history requirements.

### Correlation research

Calculate rho across aligned return observations:

- Rolling 24-hour correlation.
- Rolling 7-day correlation.
- Rolling 30-day correlation.
- Rolling 90-day correlation.
- Downside correlation.
- Correlation during market stress.
- Correlation stability.
- Lagged relationships.

Define sampling cadence and minimum effective observations for every window.

Do not select assets purely because historical pairwise correlation is low.

### Factor research

Evaluate exposure to:

- BTC market beta.
- Broad cryptocurrency market returns.
- Momentum.
- Volatility.
- Liquidity.
- Size, where reliable point-in-time data exists.

Calculate factor-adjusted alpha and residual risk.

Use regularised or otherwise stable estimates where sample size is limited.

### Acceptance

An asset should advance when it provides:

- Sufficient tradable historical evidence.
- Credible strategy expectancy.
- Adequate liquidity.
- Acceptable execution costs.
- Incremental portfolio benefit.
- Robustness across relevant market conditions.

Reject assets that merely duplicate existing exposure without improving portfolio outcomes.

---

## QEPR-05 — Strategy correlation and diversification

### Objective

Identify genuinely independent sources of trading returns.

### Required analyses

Calculate strategy correlations using aligned daily marked-to-market return streams.

Include legitimate inactive days as zero strategy P&L where the strategy had complete data and no exposure.

Do not convert missing evidence into zero returns.

Measure:

- Pearson correlation.
- Rank correlation.
- Downside correlation.
- Tail dependence.
- Rolling correlation.
- Entry overlap.
- Holding-period overlap.
- Directional exposure overlap.
- Factor-adjusted return correlation.
- Conditional correlation during market stress.

### Clustering

Cluster strategies by economic behaviour rather than detector name alone.

Investigate:

- Exact duplicate configurations.
- Shared market beta.
- Shared momentum exposure.
- Shared reversal exposure.
- Similar execution horizons.
- Correlated downside risk.

Estimate effective independent bets using documented covariance or risk-concentration measures.

### Ensemble research

Evaluate combining neighbouring robust configurations rather than selecting isolated parameter optima.

Test equal-weight ensembles against individual best-performing configurations.

### Acceptance

Demonstrate diversification benefit through chronological portfolio comparisons.

A larger strategy count is not evidence of diversification.

Do not allocate independent risk budgets to configurations that behave as one economic position.

---

## QEPR-06 — Shared-capital portfolio optimisation

### Objective

Maximise risk-adjusted returns on total available capital rather than aggregate fixed-notional trade profits.

### Portfolio simulation requirements

Implement or adapt a conserved shared-capital ledger supporting:

- Starting capital.
- Available cash.
- Reserved capital.
- Position quantities.
- Entry and exit costs.
- Marked-to-market positions.
- Realised and unrealised P&L.
- Financing.
- Simultaneous opportunities.
- Capital contention.
- Rejected trades.
- Exposure limits.
- Daily equity.
- Drawdown.

Prevent reuse of unavailable capital.

Ensure position marks and realised cash flows reconcile.

### Position sizing

Compare:

1. Equal notional.
2. Fixed risk per trade.
3. Volatility-adjusted sizing using sigma.
4. Strategy-cluster risk budgets.
5. Covariance-aware allocation.
6. Conservative risk-parity approaches.
7. Constrained optimisation using training-only estimates.

Do not use unconstrained Kelly sizing or unstable covariance inversion as a default.

Use shrinkage or other stable covariance estimation where appropriate.

### Risk constraints

Evaluate:

- Gross exposure.
- Net exposure.
- Per-asset concentration.
- Per-strategy concentration.
- Per-cluster concentration.
- Market beta.
- Marginal risk contribution.
- Expected shortfall.
- Drawdown limits.
- Liquidity and capacity.

Initial gross exposure limit: 1× capital.

Leverage research is a separate conditional experiment after demonstrating an unleveraged edge.

### Metrics

Report:

- Net return on total capital.
- Annualised return.
- Annualised volatility.
- Sharpe.
- Sortino.
- Calmar.
- Maximum drawdown.
- Drawdown duration.
- Expected shortfall.
- Turnover.
- Capital utilisation.
- Average and peak exposure.
- Trading frequency.
- Cost contribution.
- Rejected opportunities.
- Risk concentration.

Use appropriate cryptocurrency calendar annualisation and dependence-aware uncertainty estimates.

### Acceptance

The portfolio must reconcile economically and demonstrate chronological improvement over simple baselines.

Compare against:

- Cash.
- BTC buy-and-hold.
- Appropriate diversified crypto exposure.
- Equal-weight strategy portfolio.
- Existing daily strategy portfolio.

Use comparable periods and cost assumptions.

Prefer simpler portfolios when sophisticated optimisation provides no reliable incremental benefit.

---

## QEPR-07 — Adversarial validation and execution resilience

### Objective

Attempt to disprove the strongest research findings.

### Cost stress

Evaluate additional round-trip costs of:

- 10 basis points.
- 20 basis points.
- 30 basis points.
- 50 basis points.

Also evaluate venue-specific maker/taker combinations, spread, slippage and financing scenarios.

### Execution stress

Investigate:

- Delayed entry.
- Delayed exit.
- Missed fills.
- Partial fills.
- Stop slippage.
- Gap events.
- Ambiguous intrabar ordering.
- Liquidity deterioration.
- Order rejection.
- Temporary data outages.
- Exchange unavailability.
- Capacity constraints.

Use richer historical data where required.

### Statistical stress

Investigate:

- Parameter perturbation.
- Alternative training windows.
- Alternative evaluation periods.
- Different bootstrap block lengths.
- Removal of exceptional profitable periods.
- Removal of the best trades.
- Alternative assets.
- Alternative venues where comparable data exists.
- Negative-control performance.
- Selection instability.

### Acceptance

Record the conditions under which each strategy and portfolio fails.

Do not require every strategy to survive arbitrary extreme assumptions, but require a credible operating envelope with conservative execution costs.

Reject strategies whose profitability depends on implausibly precise execution or isolated parameter choices.

---

## QEPR-08 — Adaptive Learning and edge deterioration

### Objective

Determine whether adaptive strategy selection improves performance relative to static allocation.

### Research state model

Evaluate transitions between:

- Research.
- Validated historical candidate.
- Scouting.
- Paper active.
- Eligible for promotion.
- Degraded.
- Suspended.
- Recovery evaluation.

Map these concepts onto existing Learning functionality before proposing new states.

### Monitoring dimensions

- Rolling net expectancy.
- Confidence-adjusted performance.
- Effective sample size.
- Execution quality.
- Cost drift.
- Regime-dependent performance.
- Correlation drift.
- Drawdown.
- Edge half-life.
- Parameter stability.

### Adaptation requirements

Evaluate:

- Activation.
- Deactivation.
- Risk reduction.
- Capital reallocation.
- Recovery.
- Revalidation cadence.

Use minimum evidence requirements and hysteresis to avoid excessive switching.

Do not continuously optimise parameters in response to recent losses without evidence of genuine improvement.

### Acceptance

Adaptive policies must outperform or improve downside risk relative to static baselines in chronological evaluation after accounting for turnover and switching costs.

Historical simulations must remain isolated from operational Learning promotion evidence.

---

## QEPR-09 — Forward paper validation

### Objective

Obtain genuinely unseen evidence after research choices have been frozen.

### Requirements

Freeze:

- Strategy definitions.
- Parameters.
- Asset universe selection rules.
- Regime logic.
- Portfolio allocation rules.
- Cost assumptions.
- Risk limits.
- Promotion criteria.
- Evaluation protocol.

Record the freeze timestamp and configuration hash.

Run shadow or paper execution through the existing platform only after operational dependencies are accepted.

Collect:

- Decision timestamps.
- Source evidence.
- Executable quotes.
- Intended orders.
- Actual paper fills.
- Fees.
- Slippage.
- Financing.
- Position marks.
- Rejections.
- Risk decisions.
- Counterfactual outcomes.

Compare observed paper behaviour against historical research assumptions.

### Acceptance

Predeclare the forward observation period and effective sample requirements before starting.

Evaluate evidence sufficiency based on holding periods, independent opportunities and statistical uncertainty rather than elapsed time alone.

No strategy is promoted solely because it has completed a fixed number of calendar days.

Do not reset an unfavourable forward evaluation by repeatedly changing the strategy configuration.

---

## QEPR-10 — Existing platform integration

### Objective

Transfer validated research findings into the existing architecture with minimal duplication.

### Preconditions

- Relevant V35.5 acceptance gates satisfied.
- QEPR research integrity established.
- Chronological validation completed.
- Execution resilience evaluated.
- Forward paper evidence sufficient.
- Operational evidence lineage available.
- Explicit user authorisation.

### Integration assessment

For every validated capability identify:

- Existing owning service.
- Existing configuration mechanisms.
- Existing risk controls.
- Existing Learning policy contracts.
- Existing Scout capabilities.
- Existing Strategy registration.
- Required source evidence.
- Genuine implementation gaps.
- Migration and rollback requirements.

Do not create a new service where an existing service already owns the responsibility.

Do not weaken operational safety gates to accommodate research findings.

No live deployment or real-money activation without explicit authorisation.

---

## 9. Research evidence contract

Every experiment must record:

- Unique experiment identifier.
- Parent experiment.
- Research hypothesis.
- Source code revision.
- Dataset checksums.
- Data coverage.
- Configuration hash.
- Random seed.
- Candidate search space.
- Candidate count.
- Selection method.
- Training boundaries.
- Evaluation boundaries.
- Purge and embargo rules.
- Cost assumptions.
- Execution assumptions.
- Runtime.
- Hardware.
- Output artefacts.
- Known limitations.
- Acceptance decision.

Separate evidence classifications: E0 invalid/insufficient; E1 exploratory historical; E2 training-qualified; E3 retrospective chronological; E4 frozen forward paper; E5 operationally accepted.

Do not allow lower evidence classifications to masquerade as higher ones.

Preserve unsuccessful experiments and rejected candidates.

---

## 10. Computational efficiency

Research throughput is important.

Use:

- Cached validated datasets.
- Cached detector replay.
- Cached causal features.
- Vectorised numerical operations.
- Numba where appropriate.
- Rust where justified.
- Parallel independent experiments.
- Compact columnar or binary artefacts where beneficial.
- Incremental experiment checkpoints.
- Deterministic reusable intermediate results.

Avoid:

- Repeated full-history detector replay without input changes.
- Repeated calculation of identical features.
- Repeated simulation of identical configurations.
- Excessive JSON parsing in hot numerical loops.
- Repeated full Rust workspace builds.
- Unnecessary production integration tests during isolated research.
- Repeated repository discovery.

Measure wall-clock runtime, memory and output size for substantial workloads.

Benchmark representative workloads before undertaking architectural rewrites.

Preserve numerical correctness when optimising.

---

## 11. Reporting requirements

At the end of every completed work package report:

### Progress

- Completed tasks.
- Remaining tasks.
- Acceptance status.
- Dependencies.
- Genuine blockers.

### Research results

- Hypothesis tested.
- Dataset coverage.
- Candidate counts.
- Benchmark results.
- Net performance.
- Statistical uncertainty.
- Robustness.
- Failure conditions.
- Rejected hypotheses.

### Engineering

- Files created or changed.
- Existing functionality reused.
- New functionality justified.
- Tests executed.
- Runtime.
- Reproducibility evidence.

### Next action

Identify the next highest-priority dependency.

Do not report a work package as complete simply because code exists.

Distinguish implementation, execution, reconciliation, statistical validation and final acceptance.

---

## 12. Initial execution instruction

Begin with QEPR-00 only.

1. Inspect repository instructions and current Beads state.
2. Establish isolation from V35.5.
3. Verify the handover checkpoint.
4. Inspect and reconcile existing V13 artefacts.
5. Review the existing research and production quantitative capability inventory.
6. Establish the durable QEPR specification and Beads dependency graph.
7. Produce the research integrity audit.
8. Correct the identified methodological issues in isolated research outputs.
9. Execute focused validation.
10. Report QEPR-00 acceptance status.

Resume the remaining QEPR-00 work at Step 19; do not immediately implement subsequent packages.

Initial ten-asset downloads and replay are already completed provisionally under QEPR-00. Do not begin new strategy discovery, portfolio optimisation or production integration until their dependencies are satisfied.

Proceed autonomously within the approved work package, maintaining durable checkpoints.

If a hypothesis fails, report the failure rather than changing the acceptance criteria retrospectively.

The objective is to establish whether a sustainable trading edge exists, not to prove that one must exist.
