# QEPR downstream execution order (Agent 2)

This runbook consumes immutable Agent 1 artifacts and Agent 2 research outputs. It does not launch or change simulations. Do not modify production code, databases, deployed services, frozen simulation inputs, or Agent 1 artifact directories.

## Accepted final handover and reader

Agent 1’s final handover passed census, checkpoint, component-hash, base/delta-disjointness and registry reconciliation. Start with `global_shard_manifest.json`, `qepr_reader.py`, `run_manifest.json`, and `AGENT2_HANDOVER.md` under `/home/ronnie/qepr/runs/historical-simulation-v1`. Records are fixed 42-byte little-endian; do not assume Parquet, Arrow IPC or JSONL. Use `/home/ronnie/btc_backtest/.venv/bin/python` for NumPy work.

Frozen global-manifest SHA-256: `d92f639b1d0a8ef5f476978fcce10f85a105f368ed27be9e1b37f96462e7eae3`. Run-manifest SHA-256: `f36e675ce7b36a88989f8165078b7daebb7a2149c7116eb886ca26b7175125d2`. Handover reconciles 80 shards / 140 components, 727,931 eligible configurations, 2,711,246,024 engine calls and 2,712,215,929 outcome/disposition records. Keep configuration count, engine calls and outcome records distinct.

The fold annual summary is only a fold-independent sufficient-statistic artifact, not a daily strategy-return panel. Lifecycle-aware standalone daily returns and marked equity are being reconstructed from compact outcomes, event joins, candles and daily marks with the resumable builder `/home/ronnie/qepr/agent2-validation/v1/research-infra/marked/build_shard_return_panel.py`. It verifies output fingerprints and final census before writing `panel_manifest.json`. Panel rows are keyed by explicit `row` in each config JSONL record; JSONL line order must not be used as panel row order. This panel is standalone, not shared-capital portfolio evidence, selection or inference. The prior `qepr_binary_outcome_reader.py` preflight describes superseded pre-handover conditions.

## Search-family accounting

The historical V13 `~2.49m` value is an approximate context-test count, not engine calls, unique execution configurations or independent hypotheses. V13.6 retained 64,956 period-eligible rows / 807 candidates; V13.7 retained 31,010 / 237; V13.9C retained 5,549 post-filter candidates / 132 shortlist. The full V13.9C tested-row/context census is absent from retained artifacts: the source’s counters are transient in-memory values and only filtered candidate outputs survive. Exact reconstruction requires replaying the legacy screen against its historical inputs and selector semantics (simulation-owner work). QEPR-derived context dispositions are not a V13 census.

Keep V13 and corrected QEPR search families distinct. QEPR results are retrospective exploratory evidence with prior adaptive research exposure; no combined-family adjustment, independence assumption or confirmatory claim is currently supported. The corrected QEPR family contains 727,931 eligible configurations; an execution/outcome record is not itself a hypothesis. Do not indefinitely block independent QEPR engineering on the missing V13 census.

## Dependency order after handover

1. Preserve the global universe, shard/checkpoint manifests and dependency graph. Consume compact outcomes through the authoritative reader; retain unresolved, invalid, rejected and missing-data dispositions.
2. Use QEPR-02 expanding/rolling/nested folds and outcome-availability purging. Only outcomes available strictly before the purged training cutoff may fit transforms, regimes or selection; outer outcomes remain isolated.
3. Apply matched-control assignments under the frozen QEPR-C protocol. Preserve same-segment rules, common nested draws, reuse counts, overlap and shortfalls. Reused-control uplift remains descriptive until a valid joint dependence method is accepted.
4. Validate lifecycle-aware daily marked standalone streams before strategy-level dependence, diversification or inference. Shared-capital results require the separate cash/position ledger and frozen D assumptions.
5. Global family inference requires the full aligned strategy/benchmark return family, validated SPA or equivalent, complete multiplicity scope and calibration. Never shrink the family to survivors or select on full-history profitability.
6. QEPR-03: regime thresholds and parameter choices fitted on training folds only; evaluate outer incremental benefit.
7. QEPR-04: multi-asset eligibility, data-gap and cost checks. QEPR-05: dependence/diversification from aligned strategy marks, not asset returns. QEPR-06: shared-capital allocation only after D choices and ledger validation. QEPR-07: adversarial and cost stress. QEPR-08: historical Learning-prior evaluation only after preceding evidence gates; no policy publication.
8. Keep exploratory, training, retrospective, forward and operational evidence separate. Historical production parity remains unproven; 359 synthetic ingestion comparisons establish only their tested scope.

## Frozen global-inference Monte Carlo rule

Use 14-day stationary blocks as primary, 7/30-day sensitivity, alpha 0.05 and 95% confidence intervals. Run 2,000 diagnostic draws separately; they are not pooled with formal draws and cannot determine selection. The frozen formal Monte Carlo rule is exactly one batch of 10,000 draws (the approved minimum), with no interim peeking or result-dependent extension. Use common calendar indices across the full configuration family. For SPA exceedance count `k`, report `(k+1)/10001` and a two-sided 95% Hoeffding Monte Carlo interval around `k/10000`, clipped to `[0,1]`; the fixed radius is `sqrt(log(40)/(2*10000))`. If that interval includes 0.05, report Monte Carlo inconclusive. For percentile `q`, report empirical quantiles at `max(0,q-epsilon)` and `min(1,q+epsilon)` as Monte Carlo endpoint uncertainty, separately from statistical intervals. Seed `numpy.random.default_rng` from the first 128 bits (big-endian) of `SHA256(ASCII(final_run_manifest_sha256) || 0x00 || UTF8("QEPR-C-SPA-14d-formal-v1"))`; derive 7d/30d suffixes by replacing `14d`. Use a separate `...-diagnostic-v1` namespace. These sampling choices do not certify SPA or waive input/calibration gates.

## Independent validation commands

Run focused QEPR Python suites from their own research-infra directories using the isolated venv. The Step19 production fixture remains synthetic and limited to its tested production-input route; historical OHLCV replay is approximate and cannot establish production equivalence.
