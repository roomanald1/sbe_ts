QEPR-A — Quantitative Mathematics and Statistical Contracts

## Revision authority — 13 December 2026

This v1.1 suite preserves the original research contracts except where explicitly amended. Read QEPRv1.1_E.md first for current gates, dependencies and execution checkpoint. Its explicit amendments supersede stale sequencing/status statements; A owns mathematics, B data, C inference, D allocation, and the master owns scope. Unresolved conflicts block only the affected experiment. Numerical defaults require pre-run freeze; no retrospective threshold changes. V35.5 final acceptance and revision are pending verification, not assumed. No production changes, policy publication, deployment, live trading or push are authorised by this revision. WSL-first isolated research; use agents only for demonstrated gaps. Resume at Step 19 after engineering freeze and user execution approval.

Version: 1.0 draft | Parent: QEPR v1.1
Agent mandate
This is a supplementary specification, not a replacement for the QEPR master plan. Do not begin implementation until V35.5 engineering is complete and the user authorises QEPR. Start with QEPR-00 only. Preserve existing V13 artefacts and operational safety gates. Use Beads for dependencies and durable progress, bd remember for reusable discoveries, isolated research outputs, and serialized Cargo validation. No deployment, policy publication, live trading, unrelated commits or remote pushes. A negative research result is a successful completed experiment, not a reason to change acceptance criteria.

All numerical thresholds below are proposed research defaults, not empirically established rules or replacements for operational Learning gates. Freeze experiment settings before evaluation; record deviations and their justification. Distinguish market exposure, predictive edge, execution edge and random variation. Optimise net return on total portfolio capital, not summed fixed-notional trade profits.
1. Return and cost contracts
Use decimal returns internally, basis points for cost inputs (1 bp = 0.0001), UTC timestamps, explicit instrument and currency, and calendar-day sampling for crypto. Preserve full precision until reporting. Reject nonfinite inputs, nonpositive prices and invalid denominators; report undefined metrics explicitly rather than silently substituting zero.

For linear instruments, direction d = +1 long, -1 short:

\(r_g=d(P_{exit}-P_{entry})/P_{entry}\)
\(r_n=r_g-C_{total}/N_{entry}\)

Use actual executed notionals for fees, financing, borrow and settlement. Do not double-count slippage already embedded in fills. For partial fills use quantity-weighted cash flows. Instrument-specific accounting overrides this simplified linear formula.

Daily portfolio return (no external flows): $r_t=(E_t-E_{t-1})/E_{t-1}$. Adjust for external flows when present. Equity includes cash and marked positions, liabilities and reservations without double counting. CAGR = $(E_T/E_0)^{365/D}-1$ for positive equity and D elapsed calendar days; report insolvency separately.

Produce gross and net trade returns, aligned daily marked returns, matched-control returns, factor-adjusted returns and conserved shared-capital returns. Never calculate portfolio Sharpe or drawdown from overlapping trade returns. Legitimate inactive days may have zero P&L; missing observations must not become zero.
Cost scenarios
Existing V13 indicative assumptions: entry 8 bps, exit 10 bps, slippage 2 bps per side, illustrative short financing 5 bps/day. Verify venue-specific costs and short availability. Candle fills are not evidence of maker execution.
Scenario	Additional round-trip bps	Indicative total before financing
Base	0	22 bps
Mild	10	32 bps
Primary stress	20	42 bps
Severe	30	52 bps
Extreme	50	72 bps


Illustrative additive cost = entry fee + exit fee + 2 × per-side slippage + stress + daily financing × holding days. Break-even gross return equals this cost; actual simulation must use executed cash flows. Primary robustness hypothesis: positive aggregate chronological expectancy under +20 bps. Severe/extreme scenarios establish failure boundaries, not universal rejection rules.
2. Trade economics
- Net expectancy: $\mu=\sum_i r_i/N=p_w\bar W-p_l\bar L$, with loss magnitude positive and zero-return observations included in N.
- Profit factor: sum positive net monetary P&L / absolute sum negative net monetary P&L. Report infinite/undefined if no losses; do not fabricate finite values.
- Break-even win rate (conditional on nonzero outcomes): $L/(W+L)$ using realised net average wins/losses, not advertised target/stop distances.
- Risk-normalised return: $R_i=PnL_{net,i}/Risk_{initial,i}$. Initial monetary risk immutable; stop changes cannot revise denominator. Missing initial risk makes R undefined.
- Capital efficiency: $CE=\sum_i PnL_i/\sum_i N_i h_i$, profit per capital-hour; use time-integrated committed capital for varying position size. Screening metric only, not portfolio ROI.
Report win rate, average win/loss, trade duration, downside tails, MFE/MAE where supported, sample counts and capital consumption.
3. Sigma — volatility
Sample standard deviation: $\sigma=\sqrt{\sum_i(r_i-\bar r)^2/(n-1)}$. Conventional daily annualisation: $\sigma_a=\sigma_d\sqrt{365}$. Report dependence-adjusted estimates when serial correlation matters. Use consistent return convention and cadence within each estimate.
Window	Cadence	Nominal returns
1 hour	1 minute	60
24 hours	15 minutes	96
7 days	1 hour	168
30 days	4 hours	180
90 days	1 day	90


Require 90% coverage as initial quality default; no future observations, no returns bridging missing intervals without explicit disposition. One-minute metrics require richer data than existing 15m candles. Inverse-volatility sizing hypothesis: $w_i\propto1/\sigma_i$. Standalone target-vol exposure = target volatility / asset volatility. Apply floors, caps, liquidity and portfolio covariance constraints; never divide by zero or sum standalone exposures as a portfolio allocation.
4. Rho — correlation
$\rho_{ij}=Cov(r_i,r_j)/(\sigma_i\sigma_j)$. Use aligned observations, sample covariance, and identical cadence. Constant streams have undefined correlation. Asset windows/cadences: 24h/15m, 7d/1h, 30d/4h, 90d/1d. Require 90% aligned coverage; strategic estimates require at least 60 aligned daily observations and dependence-aware uncertainty. These are proposed defaults, not proof of independence.

Descriptive bands: strong inverse [-1,-.7], moderate inverse (-.7,-.3), weak [-.3,.3], moderate positive (.3,.7), strong positive [.7,.9), very strong positive [.9,1]. No automatic allocation rule follows from these bands.

Distinguish asset returns, strategy marked returns, rank correlation, downside correlation, stress correlation, lagged relationships, residual correlation, entry overlap and signed exposure overlap. Define downside/stress subsets causally using training-frozen thresholds; report subset size and uncertainty. Do not treat pairwise-complete estimates as a valid joint covariance matrix without PSD validation.
5. Beta and alpha
$\beta_i=Cov(r_i,r_m)/Var(r_m)$.

Single factor: $r_{i,t}-r_{f,t}=\alpha_i+\beta_i(r_{m,t}-r_{f,t})+\epsilon_t$.

Multiple factors: $r_{i,t}-r_{f,t}=\alpha_i+\sum_k\beta_{ik}F_{k,t}+\epsilon_t$.

Use BTC initially, then a point-in-time broad crypto benchmark. Evaluate momentum, volatility, liquidity and size factors only with reliable historical inputs. Use trailing 30/90/180-day estimates; 30-day estimates diagnostic. Require adequate observations relative to parameter count and report rank deficiency. Report beta by bullish, bearish and stressed periods; coefficients, confidence intervals, residual volatility, R² and benchmark sensitivity. Use HAC or block-bootstrap inference. Document cash/risk-free convention and factor construction. Alpha is a regression intercept, not proof of predictive edge; simple period return minus beta × market return is only an illustration, not formal alpha. Efficient passive exposure can be useful without being independent alpha.
6. Covariance and allocation risk
$\Sigma_{ij}=\rho_{ij}\sigma_i\sigma_j$.

$\sigma_p^2=w^T\Sigma w$, $\sigma_p=\sqrt{w^T\Sigma w}$.

$MRC_i=(\Sigma w)_i/\sigma_p$, $RC_i=w_i MRC_i$; signed component contributions sum to portfolio volatility when positive. Negative contributions may indicate hedging. Undefined at zero portfolio volatility.

Require symmetric PSD covariance with documented numerical tolerance. Compare sample covariance with shrinkage $\hat\Sigma=(1-\lambda)S+\lambda T$, lambda in [0,1], training-only estimation. Reject invalid matrices or explicitly regularise and record the change. Avoid unconstrained inversion. Signed weights must reflect actual exposures; initial gross exposure <= 1× equity. Shorting requires instrument availability and conserved collateral accounting. Do not assume short proceeds create free capital.
7. Portfolio performance
- Sharpe: $SR=\sqrt{365},mean(r_t-r_{f,t})/sd(r_t-r_{f,t})$ using aligned daily excess returns. Also report dependence-adjusted Sharpe using long-run variance (e.g. Newey-West with documented bandwidth).
- Sortino: $\sqrt{365}(\bar r-MAR)/\sqrt{\sum_t\min(r_t-MAR,0)^2/N}$, MAR daily and declared.
- Drawdown: $DD_t=1-E_t/\max_{s\le t}E_s$; MDD = max drawdown; include starting equity and duration.
- Calmar: CAGR/MDD; undefined at zero drawdown.
- Expected shortfall for loss L: $ES_q=(1-q)^{-1}\int_q^1 VaR_u(L)du$. Empirical calculation must handle fractional tail mass consistently. Report 95% and 99%, latter diagnostic when independent extremes are scarce.
Report return, volatility, turnover, utilisation, average/peak exposure, financing, fees, rejected opportunities and concentration. Ambitions: CAGR 15–30%, Sharpe >1.5, MDD <15%, proposed Sortino >2, Calmar >1, approximately 5–10 trades/day, +20 bps primary stress. These are not mandatory optimisation targets or forecasts. Compare cash, BTC, diversified crypto, equal-weight strategies and existing daily strategy portfolio on comparable periods/costs.
8. Dependence and effective sample size
Autocorrelation $\rho_k=Corr(r_t,r_{t-k})$. Approximate stationary-series ESS: $N_{eff}=N/(1+2\sum_{k=1}^K\rho_k)$ with documented truncation and valid positive long-run variance. AR(1) illustration: $N(1-\rho_1)/(1+\rho_1)$. Do not apply mechanically to irregular overlapping trades. Use calendar clustering and dependence-aware resampling, accounting for overlapping holdings, shared market movements, reused controls and parameter variants. Report estimator, nominal count, active days and uncertainty. Existing 161,625 paired observations and 1,306,597 parameter trades are not independent opportunities.
Stage	Nominal trades	Effective observations	Active days
Exploratory	100	Report	Report
Statistical candidate	100	30	30
Aggregate chronological	200	50	60
Strong historical	500	100	120


Proposed research defaults only. Predeclare a separate low-frequency route using independent holding episodes and calendar coverage before testing; do not invent exemptions after observing outcomes. Existing operational gates unchanged.
9. Bootstrap and matched controls
Use stationary or calendar-block bootstrap preserving temporal dependence. Primary expected block length 14 calendar days, sensitivity 7 and 30. Diagnostic 2,000 replicates, formal at least 10,000, increased for required tail resolution/multiplicity. Primary hypothesis net expectancy >0; report 95% confidence intervals and one-sided lower bounds with explicit convention. Freeze method and seeds. Shared resampling indices for aligned candidate/control/portfolio comparisons. Resample calendar blocks with paired numerator and denominator for trade-weighted expectancy; do not silently substitute equal-day weighting. Preserve cross-strategy dependence and report unresolved outcomes.

Matched uplift: $\Delta_i=r_{actual,i}-\sum_j r_{control,ij}/K_i$; aggregate $\bar\Delta=\sum_i\Delta_i/N$. Correct V13 matching: deterministic common draws across comparable configurations, same contiguous data segment, actual event excluded, causal matching features, record control reuse/overlap, test 5/20/50 controls where available, explicit insufficient coverage. Compare independent control risk geometry, transferred actual risk geometry, unfiltered detector and passive/directional benchmarks. Report matching quality and coverage; do not silently relax criteria. Account for reused controls and overlapping outcomes in inference. Positive point estimates alone are not strong evidence; report selection-adjusted lower bounds where valid.
10. Multiple testing and chronology
V13 screened approximately 2.49 million context/configuration tests and retained 5,549 candidates. Do not test only survivors and claim selection-adjusted validation. Reconstruct original search census, including rejected trials; if impossible label exploratory and quantify missing coverage. Under a global null, expected nominal false positives = number of tests × alpha (not an estimate of actual V13 false discoveries).

Assess Hansen SPA on aligned benchmark-relative return matrices; Deflated Sharpe only with suitable trial history and distribution inputs; FDR procedures with documented dependence assumptions; PBO only with suitable trial matrices. No mechanical application or unsupported adjusted significance claims. Negative controls: matched random, inverted direction, delayed signals, within-segment randomisation, placebo features, passive exposure.

Nested chronological selection, training-only thresholds and hyperparameters. Purge training outcomes not resolved before cutoff; embargo where feature/label dependencies require. Do not classify by entry year alone. Previously inspected 2019–2026 data is retrospective, not untouched. Freeze selection rules before reconstructed folds. Missing future observations must be unresolved or handled by predeclared conservative gap rules, not retrospectively excluded. Detailed selection algorithm belongs to QEPR-C.
11. Effective independent bets and duplication
Correlation eigenvalue participation ratio: $N_{dim}=(\sum_i\lambda_i)^2/\sum_i\lambda_i^2$ for valid correlation matrix. Equal-correlation illustration: $N/[1+(N-1)\rho^2]$. This measures effective dimensionality, not allocated independent bets; supplement with signed component risk and concentration. Exact fingerprints include asset, instrument, direction, entry/exit timestamps and economic returns with documented canonical encoding/precision. Preserve membership and lineage. Separate exact duplicates from near-duplicates, overlapping exposure and statistical clusters. Hierarchical clustering using return correlation with 0.70/0.80/0.90 sensitivity, supplemented by entry/holding overlap, factor and stress exposure. Document linkage and distance. Never turn statistical similarity into V35.5 authoritative causal identity.
12. Market regimes
Trailing return $R_h=P_t/P_{t-h}-1$. Normalised trend $T_h=R_h/\sigma_h$ where volatility is scaled to the equivalent horizon, not an unmatched per-bar standard deviation. Volatility ratio $V_t=\sigma_{short}/\sigma_{long}$ with comparable annualisation/cadence. Breadth $B_t=\sum_i I(P_{i,t}>SMA_{i,t})/N_t$ using point-in-time eligible assets and explicit coverage. Flow $TF=(V_{buy}-V_{sell})/(V_{buy}+V_{sell})$; zero volume undefined.

Initial hypotheses: bullish/neutral/bearish normalised trend, low/normal/high volatility percentiles, normal/stressed liquidity, weak/mixed/strong breadth, negative/neutral/positive flow, dispersed/concentrated correlation. Use causal trailing 24h/7d/30d/90d horizons where appropriate. Fit thresholds on training only. Evaluate transition delay, persistence, uncertainty, reduced sample size, turnover and incremental chronological benefit over unconditional strategy. Avoid exhaustive regime combinations. Exact thresholds are unresolved pending QEPR-C; do not tune on evaluation data.
13. Adaptive Learning and decay
EW expectancy $\mu_t=\lambda\mu_{t-1}+(1-\lambda)r_t$, $\lambda=2^{-1/h}$ for half-life h observation periods. For irregular elapsed time use $\lambda_t=2^{-\Delta t/h}$ with consistent time units. Declare initialization and missing-data treatment. Weighting half-life is not an empirical estimate of edge decay. Compare 7/30/90-day weighting hypotheses; monitor 7-day warning, 30-day tactical, 90-day stability and 180-day structural baseline. Track confidence-adjusted expectancy, effective sample, costs, execution, regime, correlation drift, drawdown and parameter stability.

Research state model: research → validated historical candidate → scouting/paper → eligible/active allocation → degraded → suspended → recovery evaluation. Map onto existing Learning contracts before adding states. Require minimum evidence, hysteresis and fresh independent recovery evidence; do not suspend solely on a few losses. Compare adaptive policies against static allocation after switching costs. Exact transition thresholds belong to QEPR-C/D and remain unresolved. Never publish historical evidence as operational promotion evidence.
14. Acceptance and evidence classification
Gate	Requirement
A1 Integrity	No known lookahead or unresolved accounting discrepancy
A2 Economics	Positive net expectancy
A3 Sample	Adequate effective observations and calendar coverage for claim
A4 Benchmark	Incremental benefit over appropriate controls
A5 Confidence	Dependence-aware and selection-aware inference; limitations explicit
A6 Chronology	Positive aggregate retrospective OOS expectancy
A7 Resilience	Positive aggregate expectancy at +20 bps primary stress
A8 Stability	Not dependent on isolated parameter optimum
A9 Portfolio	Incremental return or risk-adjusted benefit under conserved capital
A10 Forward	Sufficient genuinely unseen frozen paper evidence


These are proposed staged research gates; exact adjusted significance, low-frequency route, stability and portfolio advancement criteria must be frozen in QEPR-C/D/E before relevant evaluation. Do not conflate completed experiments with accepted candidates. Evidence: E0 invalid/insufficient; E1 exploratory historical; E2 training-qualified; E3 retrospective chronological; E4 frozen forward paper; E5 operationally accepted. Preserve all failures. No promotion solely because calendar time elapsed.
15. Deterministic numerical fixtures
Fixture	Expected
Identical nonconstant streams	rho = 1
Inverse nonconstant streams	rho = -1
Constant stream	rho undefined
Equal weights, sigma=40% each, rho=0	portfolio sigma=28.284271%
Same, rho=1	40%
Same, rho=-1	0%; MRC undefined
Equity 100,120,90	MDD=25%
Equal monetary wins/losses	PF=1
Gross 0.50%, entry-notional cost 0.22%	net 0.28%
Actual equals control	uplift=0
Missing daily observation	explicit missing, not zero
Exact duplicate sequence	identical research fingerprint
Invalid covariance	reject or explicitly regularise
Training outcome crosses cutoff	purge
Risk contributions, positive portfolio sigma	sum equals sigma
20 equal-correlation strategies, rho=.8	effective dimensions=20/13.16 ≈1.51976
1000 stationary AR(1) observations, rho=.7	illustrative ESS≈176.47


Use independent Python reference calculations for Rust parity where practical. Document absolute/relative tolerances and deterministic seed. Add negative tests for NaN, infinity, zero denominators, missing coverage, leakage and invalid covariance. Fixtures are test-only, not operational evidence.
16. Existing capability reuse and execution
Inspect, do not assume API suitability:
- src/rust/learning/src/walk_forward_statistics.rs: stationary bootstrap, SPA, inference.
- src/rust/learning/src/walk_forward_coverage.rs: lineage, completeness and costs.
- src/rust/learning/src/scout_replay.rs: paired returns, conserved cash ledger, rolling-origin folds.
- src/rust/learning/src/scout_replay_config.rs: deterministic configuration hashing.
- src/rust/position_management/src/positions/portfolio_risk_metrics.rs: Newey-West, drawdown and risk metrics.
- src/rust/auto_trader/src/auto_trader/hedging/portfolio_hedge_risk.rs: covariance, PSD checks, portfolio risk.
- src/rust/insights/src/feeds/rolling_volatility.rs: realised volatility.
- src/rust/backtest: historical detector replay; protect untracked source.
- ~/btc_backtest: Python/Numba numerical reference; ~/qepr_handover: archive and manifests.
Classify each capability unchanged reuse, adapter, small pure-function extraction, research-specific, incompatible or unverified. Do not broadly expose private APIs or weaken operational validators. Cache validated data, replay, causal features and simulations by source/configuration hashes; avoid repeated full builds. Record experiment ID, parent, hypothesis, source revision, dataset checksums, coverage, seed, search census, selection method, fold boundaries, purge/embargo, cost/execution assumptions, runtime/hardware, outputs, limitations and acceptance decision.
17. Definition of done
After authorisation, implement only within the active QEPR package. For every implemented metric record formula, units, input contract, cadence, lookback, minimum evidence, missing-data disposition and decision use. Pass numerical fixtures, demonstrate reproducibility and conserved accounting, document statistical assumptions, reuse justified existing functionality and preserve operational evidence separation. Report unresolved decisions instead of guessing. QEPR-B/C/D/E are companion specifications in this suite. This document does not authorise their implementation or claim empirical validation.
