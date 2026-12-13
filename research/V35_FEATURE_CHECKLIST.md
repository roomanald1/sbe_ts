# v35 Functional Feature Checklist

Audit baseline: started 2026-11-30 10:14 UTC; repository HEAD `665878e1259ecb366e1dba3480b5ca1876f3894e`. Source tree was already dirty at start, including `plan.md`, `research/V35_HANDOVER.md`, Rust trading/learning/strategy/Insights/PM/Paper files, financial scripts and React models/views. Development may continue during this read-only audit; every implementation observation below is a time-bounded snapshot, not a claim about concurrent edits. The initial audit snapshot was read-only; subsequent focused regression work and matrix reconciliation are recorded below. No runtime state, layouts or services were changed.

## V35.5 final engineering checkpoint — 2026-12-13

User-authorized ordinary AutoTrader acceptance is event p50 <=25ms, p95 <=40ms, p99 <=50ms and sustained throughput >=30 signals/s. The retained identical 130-event workload at the 1ms durable batch window measures 22.767/35.448/39.619ms and 35.636/s, so ordinary latency/throughput passes this revised V35.5 gate. Historical 2/5/10ms and 100/s aspirations remain traceable as non-blocking future optimization. Emergency IOC internal p99 <=2ms, financial/durable/source/freshness/admission/reconciliation safety, 5,000-Scout soak, storage growth, representative concurrency, queue/backpressure/recovery, burst backlog/starvation and production-path integration remain mandatory and are not waived. Dedicated Beads acceptance task: sbe_ts-3h3n.5. Do not mark Objective 11 complete until those gates pass.

## Coordinator audit checkpoint — 2026-12-01

- Current checklist and matrix now contain **714 unique IDs each**, with no duplicates or orphans. Across all eight matrix gates (I/W/T/X/D/R/E/O), there are **668 PASS/PARTIAL gate entries** across **181 distinct requirements** with implementation, wiring or test evidence; **98 requirements** have cross-system, deployment or runtime evidence. These counts overlap by requirement. The Implementation column alone has 551 UNVERIFIED, 147 PARTIAL, 11 PASS, 4 DEFERRED and 1 NOT_APPLICABLE, so it is not a total-progress measure. FA-23 was added to the matrix after the audit found it in the checklist without a corresponding row.
- FA-23's missing same-symbol lifecycle regression exposed cross-lifecycle cost-basis blending in Position Management. Ledger replay now isolates canonical trade IDs before rebuilding symbol-level realized P&L and open exposure; the new account snapshot test passes and reconciles realized + unrealized + estimated exit fees to equity change. Full Position Management suite passes 106 tests with 1 ignored.
- Row-level reconciliation raised UIX-03 to PARTIAL for tested per-instance lifecycle models across the operational widget families. UI9-24 is PARTIAL for durable source-backed post-exit acquisition and continuation/path projection. The Excursions Trade replay now reuses the Closed Positions chart for the continuous entry→exit→extended path and extrema markers; fee-aware extended percentages remain separate, while full fee/cadence detail and browser acceptance are still open. Evidence wording on UI3-25/UI9-22 was aligned with the existing tested source slices.
- Current React app suite passes **380/380 tests across 71 suites**. `just diff-check` passes. Quick preparation is `REVIEW_REQUIRED`; financial health is blocked and learning/feedback/performance evidence is stale in `/home/ronnie/.cache/sbe-diagnostics/preparation_report-1lpwnaza.json`.
- Runtime, deployment, independent financial reconciliation, empirical and operator acceptance remain separate and are not established by these offline checks. Existing unrelated working-tree changes were preserved.

## Functional deliverable checkpoint — 2026-12-01

The existing 714 requirement rows remain the acceptance inventory. Work is coordinated by these six end-to-end deliverables; row-level assertion mapping is supporting evidence, not the work plan.

| Functional deliverable | Implementation | Integration | Offline verification | Remaining actionable engineering | Awaiting manual deployment | Awaiting natural market evidence |
|---|---|---|---|---|---|---|
| Autonomous parameter chain ledger | Partial: durable Scout source lineage, fee/FX-complete modeled costs, arm accounting, rolling-origin certificate builder, persistence/resolver and exact profile publication are implemented. | Partial: Learning→Strategy profile adapter and AutoTrader certificate consumer are tested, but the complete Learning-produced persisted certificate→production AutoTrader decision chain still uses a test certificate at the final consumer boundary. | Complete for component contracts; composed producer-to-decision proof remains actionable. Reuse the recorded WP3/WP5/WP11 and AutoTrader lifecycle evidence. | Add one composed persisted Learning certificate handoff through the production AutoTrader consumer and subsequent decision; preserve fail-closed negatives. Full aligned cash/flat history remains a data-contract gap, not something to impute. | Rebuild/activate the verified producer and consumer together, then verify the actual profile snapshot and decision path. | Yes: complete source-backed portfolio periods, untouched holdout and independent reconciled evidence are still needed before strict statistical certification can be accepted. |
| Financial correctness | Complete for the confirmed lifecycle cost-basis defect and source-backed executable mark contracts; historical cross-lifecycle P&L blending is fixed. | Partial: position/mark source identities and independent reconciliation consumers are implemented; current runtime route activation and complete PM interval lineage are unverified. | Complete for lifecycle accounting regression, PM/PEx source contract tests and financial snapshot contract suite. | No source change is justified by the superseded portfolio mismatch. Independent interval reconciliation and an owner-defined PEx persistence workload/SLO remain open acceptance requirements. | Yes: runtime route/interval verification requires the user's manual deployment. | Yes: complete natural source marks and uninterrupted valuation intervals are needed for empirical reconciliation. |
| Scout evidence acquisition | Complete for durable source epochs/cursors, mutation detection, paginated outcome/search histories, exact identity and cost/FX acquisition contracts. | Partial: Learning ingest and UI source paths exist; population completeness, active-position transition and accepted/excluded disposition must be verified on live data. | Complete for producer, persistence, gap/mutation and handoff tests already recorded under SC, WP3 and excursion evidence. | No identified deterministic acquisition defect remains. Keep unsupported legacy and incomplete worker rows explicitly partial. | Yes: verify rebuilt worker fleet, Learning and operator views after manual deployment. | Yes: natural Scout population, lifecycle transitions and disposition evidence are required. |
| Learning effectiveness | Complete for fee-complete excursion ingestion, positive/negative optimizer gates, validated profile update logic and profile-scoped evidence handling. | Partial: optimizer→profile persistence→AutoTrader consumer decision is tested for excursion evidence; full certificate producer chain remains in the parameter-ledger row. | Complete for the existing fee-complete positive/negative and consumer tests; reuse shared lifecycle evidence. | No additional optimizer change without eligible independent source evidence; avoid counting overlapping horizon revisions as independent samples. | Yes: confirm completed live evidence reaches Learning and published profile after deployment. | Yes: eligible independent natural outcomes, holdout evidence and promoted profile behavior remain pending. |
| Execution optimisation | Complete for executable-price, cost-aware excursion/exit counterfactual evidence contracts and extended observation continuation. | Partial: production collector, durable restart, Learning handoff and UI projections are source-integrated; broader strategy-specific horizons and live path updates require runtime activation. | Complete for deterministic cost/fee, restart, concurrent tracking, bounded 30-day schedule, short/long horizon delivery and optimizer-consumer tests already recorded. | Finish any remaining configured strategy-specific horizon cases and the single composed Learning/decision handoff where not covered by existing evidence. No hindsight-maximum policy is accepted. | Yes: verify live table updates, pending/completed state and Learning receipt after manual deployment. | Yes: observe naturally completed eligible exits over the configured horizons. |
| Adaptive allocation | Complete for continuous shared-pool exploratory sizing driven by after-cost expectancy/uncertainty, observed-day clusters, execution reliability, downside, freshness and portfolio risk; strict certificate gates remain unchanged. | Partial: shared AutoTrader candidate allocation and profile adapter are wired; learned strict certificate source proof is separately pending above. | Complete for positive/negative expectancy, missing-day/restart, execution-quality, correlation and strict fail-closed tests recorded in the allocation checkpoint. | No threshold relaxation. Complete the shared producer-to-consumer chain and retain source-backed net-evidence constraints. | Yes: verify configured Paper allocation and subsequent decisions after manual deployment. | Yes: demonstrate natural net outcomes and realized allocation adaptation. |

The earlier FA-23 mismatch description is superseded by lifecycle-aware ledger replay and the `same_symbol_round_trip_preserves_open_lifecycle_cost_basis_and_equity` regression; Beads `sbe_ts-mc3k` is closed on that evidence. The remaining runtime and market-data gates are tracked separately and do not reopen that source defect without a new matched-timestamp discrepancy.

Refined baseline: **713 unique checklist rows**: 705 approved completion requirements, 2 proposed, 4 deferred, 1 unresolved scope question and 1 audit rule (outside the delivery denominator). The prior 286 rows are retained; 426 additional approved items were made independently verifiable.

## Approved capital-allocation amendment — 2026-12-01

Paper may use progressively sized exploratory capital from the outset when current Strategy eligibility, signal quality and existing hard risk limits permit it. Full resolver-backed rolling-origin certification, independent folds, source/cost completeness and untouched 28/30-day validation remain prerequisites for fully validated trading, not for every bounded allocation. Extend the existing Learning/profile confidence, net-after-cost feedback, exploratory sizing and shared allocation pool; do not add maturity tiers, strategy-specific budget tables or a parallel validator. Allocation must grow or contract continuously with actual net outcomes and uncertainty, effective independent observations, observed date clusters, freshness, execution quality, drawdown/downside, regime and competing portfolio risk. Calendar uptime and missing observation days cannot manufacture confidence. Historical training evidence persists across restart; chronological holdout membership remains strict. Positive and negative profiles compete by uncertainty-adjusted net portfolio value, not win rate alone; win rate, average win/loss and profit factor are correlated summaries of the same return distribution and must not be double-counted. Natural market evidence and Paper runtime acceptance remain separate gates.

## React regression checkpoint — 2026-12-01 11:12 UTC

- The established React app suite `npm --prefix src/typescript/workspace/apps/react-app test` passes **370/370 tests across 71 suites** (0 failed, 0 skipped), including the current AutoTrader outcomes, Orders & Positions and compact operator UI source contracts. Full TAP output: `/home/ronnie/.cache/sbe-diagnostics/bounded-92fgrtl2.log`.
- React project-reference TypeScript check `../../node_modules/.bin/tsc -b --pretty false` passes from the app directory. Prettier passes for `AutoTraderOutcomesModel.ts`, `OrdersPositionsWidget.tsx`, `OrdersPositionsWidget.test.ts` and `ui-platform/src/components/compact_operator.tsx`.
- The combined `npm run build` reached Vite after TypeScript passed, then failed because Vite could not remove the existing `react-app/dist/assets` directory (`EACCES`). This is a build-output filesystem permission blocker, not a source/type failure; no permission or generated output was changed. Offline test/type/format checks do not establish browser, deployment or runtime acceptance.

## Coordinator offline verification checkpoint — 2026-11-30 21:37 UTC

- Fixed strict-versus-exploratory selection classification: strategy candidates lacking the resolver-backed strict certificate must pass the existing bounded exploratory gates. Updated the priority fixture to meet the existing 0.30 score floor; no production threshold or risk gate was relaxed. `signal_selection_behavior_tests` passes 6/6, `legacy_metrics_select_only_bounded_exploration_without_full_certificate` 1/1, and `signal_execution_budget_tests` 28/28.
- Tested the effective learned-profile adapter across 22 applicable strategy/direction cases with current default profile parameters, effective profile ID/version, and otherwise positive legacy edge fields. All 22 remain fail-closed at `walk_forward_history_coverage_incomplete_or_unknown` because Learning does not emit a complete resolver-backed v3 certificate. Strategy evaluator positives exist for daily bullish-only and live bullish/bearish directions; they are not AutoTrader strict-entry positives. No qualifying strict AutoTrader scenario can currently be constructed without bypassing the certificate requirement; the missing producer/resolver is the exact blocker. See `sbe_ts-khs0.4` and `.5.2`.
- Added v2 walk-forward profile binding: AutoTrader requires exact effective profile ID/version; missing or mismatched lineage fails closed. Focused AutoTrader strict-profile and chronology tests pass 1/1 each; Strategy legacy/v2 evidence-contract test passes 1/1. Learning output remains Partial/Unknown and NotValidated.
- Scout `/outcomes` no longer holds its shared cache mutex during SQLite reads, row projection, sorting or serialization. This removes avoidable queueing between concurrent page/filter cache misses. The deterministic lock-release test and bounded-cache test pass 1/1 each with the Strategy `service` feature; no live latency claim or runtime setting change.
- Extended the actual post-exit collector to 60 minutes at its existing 60-second cadence. The controlled worker test passes 1/1 for 60 source-identified marks, the exact deadline, SQLite round-trip and an interior 180-second gap rejection. The real isolated Paper lifecycle/restart test passes 1/1 and confirms no early Learning handoff. Required 100ms/500ms/1s/5s cadences and longer strategy horizons remain unverified; natural runtime evidence remains separate.
- Current React tests pass 44/44 for Scout outcomes, Orders & Positions close times, and Strategy Performance unavailable-evidence handling, plus 67/67 Decision Funnel model/view tests. Prettier passes for the touched models/views. These tests do not establish deployed UI latency, natural Scout coverage, or financial metric availability.
- Integration boundary full suites pass: AutoTrader 433 library + 9 binary tests, Strategy service-feature 291 tests, and Learning 224 library + 1 HTTP surface test. Logs are retained under `~/.cache/sbe-diagnostics/bounded-{5m3s0frl,2nn4frxo,69baifl2}.log`.
- Full Insights passes 65/65, Position Management 104 passed/1 ignored, and Paper Exchange 51 library + 5 binary tests. React project typecheck passes (`npx tsc --noEmit --pretty false -p tsconfig.json`). All 29 modified Rust files pass rustfmt check; `just diff-check` passes. These broad suites validate source code, not activation, live market outcomes or financial reconciliation.
- Strict evidence census now refuses Complete history/search without source epoch, ordered cursor range and complete archive coverage. The two new lineage negatives pass 1/1 each; full Learning passes 224 library + 1 HTTP-surface test. Upstream replay DTOs still omit that lineage and itemized fee/currency costs, so the v3 certificate remains unavailable and strict entry stays fail-closed.
- Current specialist assignment: `.q8or.11.10.2` bounded Learning evidence-request status/pagination contract. The `.11.10.1` lifecycle transition and `.11.11.5/.11.11.6` source slices are implemented/tested; natural population and runtime/operator acceptance remain separate.
- Decision Funnel stage/reason drilldown rows UI2-33 and UI2-34 now carry PARTIAL implementation/wiring/test evidence: the source-backed fanout regression proves distinct opportunity counts remain separate from raw audit rows. Heatmap population, missing-identity completeness, runtime and operator gates remain open. Implementation-column counts are updated in the reconciliation block.
- Scout `/outcomes` now invalidates its report cache after a successful durable outcome commit. A same-query report shows the new Lost row without duplication; a forced SQLite failure keeps the cached/durable row Open, preserves idempotency, and permits retry. Both deterministic tests pass 1/1; full Strategy service-feature suite passes 291/291. Natural cross-worker completeness and Learning disposition remain unverified.
- Paper mark resource measurement in the existing global-cap test reports 57,600 rows, 32 configured writes/s, one local append-at-cap observation of 13,585µs, and 7,491,584 allocated SQLite bytes (130.1 bytes/row). The full Paper Exchange suite still passes 51 + 5. Current latency targets do not define a PEx write/storage SLO; the measurement is not a threshold pass, and budget/hardware acceptance remains open.
- Offline financial contract remains 42/42 from the preceding checkpoint; retained portfolio source still has no complete terminal page and reconciliation remains blocked. No live API polling, deployment, runtime database/settings/layout mutation, or production Learning write occurred.
- Checklist checkboxes remain unchecked and matrix evidence is not promoted to PASS by these focused results. Parent lifecycle/Scout/UI and financial acceptance remain partial where their complete criteria are unmet.

## Beads checkbox reconciliation — 2026-11-30 20:45 UTC

Checklist and matrix each contain 713 unique IDs, with an exact one-to-one match. Current matrix Implementation column counts are 573 UNVERIFIED, 133 PARTIAL, 2 PASS, four DEFERRED and one NOT_APPLICABLE. UI2-35 and UI2-36 are the checked items after exact heatmap drilldown and navigation-state regression; their runtime/operator gates remain open. All other requirements remain unchecked until their implementation evidence is complete.

## Coordinator verification checkpoint — 2026-11-30 18:15 UTC

Additive verification since 16:53; this does not change the approved denominator or imply overall acceptance.

- Re-ran the expanded production AutoTrader→Position Management→Paper Exchange→Learning lifecycle after correcting Learning’s fee-schedule source-epoch comparison. `production_entry_exit_persist_in_real_position_management_ledger_across_restart` passes 1/1. The separate linked Scout coverage + reconciled-trade Learning gain test passes 1/1. The integrated lifecycle has no targeted Scout request/coverage transition and correctly keeps accepted gain blocked.
- New deterministic exit-policy tests pass 1/1 each: profile-bound profit-protection activation/giveback selects the correct exit reason, and maximum hold selects its reason at the exact profile duration boundary. No risk threshold was loosened.
- AutoTrader `signal_execution_budget_tests` now passes 22/22 after making an old shared-pool fixture explicitly exploratory and asserting only the bounded exploration floor. Legacy edge payloads without the required v3 certificate receive zero strict allocation. Audit confirms the strict-positive certificate producer is absent while Learning cost coverage is partial; a qualifying strict trade cannot be fabricated under current source contracts. No production threshold or gate changed.
- Scout `/outcomes` connection and request/response now share one end-to-end configured deadline; a delayed local RSocket test (130 ms connection phase plus 130 ms response under 200 ms overall) passes 1/1. Concurrent fanout remains capped at 32 with per-worker complete/partial/all-failed coverage preserved. No live API polling or latency claim.
- Production Learning handler wiring now passes for targeted assignment, exact source-profile Scout coverage, reconciled-trade accepted gain, paired promotion and a subsequent Strategy decision (focused tests 1/1 each; feedback tests 40/40). This fixed request completion occurring before gain linking; only that uncorrelated completed attempt can be linked. Synthetic fixture data remains isolated from deployed Learning.
- Re-ran `scripts/local/test_financial_snapshot_contract.py`: 40/40 pass, including paged intervals and preservation of incomplete coverage. This verifies collector contracts only; retained financial intervals remain unreconciled and return metrics remain unavailable.
- Existing source-backed blockers remain: retained strategy replay has one timestamp rather than the required market regimes; the current retained snapshot is blocked on interval evidence exceeding the fixed 64 MB bound. Do not enlarge bounds or infer a complete portfolio series without a bounded, identity-preserving design.
- Strict-positive AutoTrader certification, natural Learning gain, complete source-supported financial reconciliation, deployed UI response latency and operator acceptance remain open. Deterministic accepted gain, paired promotion and subsequent Strategy consumption now pass offline, as recorded below. Natural evidence is separate. No runtime API/database/settings/layout changes or deployment were made.
- Checklist and matrix still require row-level reconciliation and ownership/dependency resolution. Recheck exact IDs before handoff; no requirement status is advanced by this checkpoint alone.
- Coordinator integration now confirms Learning `feedback::tests` 40/40, targeted assignment→accepted gain 1/1, promotion→subsequent Strategy decision 1/1, and Scout outcomes single-deadline timeout 1/1. `just diff-check` and Rust formatting passed after these code changes. The React close-time focused view test passes 17/17 and the three touched UI files are Prettier clean.
- Actionable remaining implementation is underway under existing/new Beads ownership: P0 `.10.7` for bounded >64 MB cumulative portfolio intervals without raising resource caps, and `.11.11` for React Decision Funnel response-path latency. No runtime polls/deployment or financial-status advance.
- Decision Funnel filter interaction no longer starts overlapping expensive Scout fanouts: one active request is invalidated, then one follow-up uses the newest view state. `AutoTraderDiagnosticsModel.test.ts` passes 38/38, including a new rapid-filter regression; no deployed latency result is claimed. Remaining filter dimensions are checked against existing producer fields under UI2-18.
- Completed UI2-18 source check: exact profile ID and reported strict/exploratory/unknown policy filters now work for AutoTrader latest candidate details. Model/view integration tests pass 67/67 after the UI2-24/25 caveat/state regressions. Source-specific caveats disclose missing dimensions for AutoTrader cycle, persisted Insights and Scout. Exchange/profile-version/direction/horizon are not added because DTOs lack them; the row remains partial.
- UI2-24/25 now have source-specific caveats and regression coverage: producers do not share reconciled denominators and may be non-monotonic; stale, truncated, measured-zero, missing and unavailable states remain distinct across AutoTrader, persisted Insights and Scout. The updated React model/view suites pass 67/67 and Prettier is clean. UI/operator acceptance remains unverified.

## Coordinator verification checkpoint — 2026-11-30 19:15 UTC

- Implemented the existing financial pipeline's page-reference consumer in `financial_snapshot.py` and `financial.py`; it re-reads and verifies retained PM pages one at a time, preserving cursor/schema/source-total/terminal-page/duplicate/row-completeness checks. The collector does not assemble a >64 MB aggregate PM interval source file.
- Added deterministic >64 MB retained-page coverage that reconciles 651 padded intervals, plus negative cases for cursor gaps, duplicate IDs, truncation, schema changes, missing pages, and boolean values masquerading as integer schema/page-count fields. `python3 -m py_compile ...` succeeds and `python3 scripts/local/test_financial_snapshot_contract.py` passes 42/42. `just diff-check` passes.
- Resource bounds are explicit: at most 200 pages, 500 rows per page, 100,000 rows, 32,000,000 response bytes per page, one source page re-read at a time, 64,000,000 bytes per source-page file, and 48,000,000 bytes for reconciled interval detail. The page set therefore has a finite theoretical retained-input ceiling of 6.4 GB; this design preserves each page and does not raise the per-page or aggregate-source-file limits. Keep the workload/storage ceiling visible in review.
- Offline replay of retained 08:14 PM pages found 24 consecutive page files / 12,000 rows / 65,019,752 response bytes. The new page consumer verified hashes and cursor progression, then blocked because cursor 12,000 had no complete terminal page; independent reconciliation stayed BLOCKED with both return fields null. The saved source snapshot is unchanged.
- Strategy evaluator review covers all 18 registered strategies with candidate-level positive inputs: 11 daily long-only, five two-direction live, range mean-reversion both directions, and DatedCarry. Values and test references are in `sbe_ts-khs0.4`. This does not prove strict AutoTrader eligibility: learned profile provenance remains unavailable and no resolver-backed v3 certificate producer exists. Retained history still cannot form the required multi-regime/direction replay windows.
- Synthetic contract evidence and the separate incomplete retained-source replay establish the consumer's behavior, but no retained complete interval series is accepted; all profitability/return and empirical acceptance gates remain closed. No live fetch, runtime write, or deployment occurred.

## Coordinator integration checkpoint — 2026-11-30 19:23 UTC

- The production AutoTrader→PM→Paper Exchange→Learning restart test now also verifies that the exact post-exit observation deadline remains intact after reload and that the linked evidence-gain event remains reconciled/cost-complete but blocked for the intended missing targeted-request/coverage reasons. Its controlled market-feed polling retries only the exact transient “no fresh mark” response; it still requires a fresh mark, advancing cursor and expected executable quote. Focused Cargo target passes 1/1; no eligibility, freshness, reconciliation or Learning gate was loosened.
- Two specialists are active again: strict Strategy boundary coverage across all supported evaluators, and deterministic post-exit/Learning lifecycle requirements. Coordinator serializes Cargo and continues integration. Natural evidence and runtime operation remain separate.

## Coordinator strict-entry checkpoint — 2026-11-30 19:36 UTC

- The full Strategy crate now passes 119/119 after adding missing deterministic boundary coverage for monthly SMA, range probability/location, trade-flow confirmation, and DatedCarry expiry. It also corrected two stale bearish test expectations: directional magnitude above the configured absolute floor is eligible on either side. Production evaluator gates and configured thresholds were unchanged.
- These tests prove only Strategy evaluator decisions. The v3 resolver-backed cost/history/search/holdout/dependence certificate remains unavailable; the root-owned AutoTrader downstream threshold audit is still active. No strict AutoTrader trade is manufactured or claimed.
- The focused production AutoTrader→PM→Paper Exchange→Learning restart test passes 1/1 at the prior integration checkpoint. React Decision Funnel suite passes 67/67; financial contracts pass 42/42. Live evidence and performance acceptance were not polled.
- Scout Outcomes now retains and renders source-provided evaluated/closed/observed times, open duration, exit scenario, per-horizon net/gross/cost/markout and path completeness/reason/sample/gap/MFE/MAE. A positive resolved summary with an empty/failed bounded retry is labeled incomplete/unavailable, not genuine zero. The producer omits expiry, actual exit fill/price, live mark and open net return, which remain explicitly unavailable. Focused Scout/Orders React model/view suites pass 42/42; browser/runtime acceptance remains separate.
- AutoTrader RSocket deterministic recovery test now passes within the focused Model/RSocket suite 15/15: after a transport failure it retains old timestamp/counts with an explicit error, then the next ordinary status poll reconnects to a newer authoritative payload and clears the error without model reset. No live/browser or layout changes.

## Coordinator gate and UI checkpoint — 2026-11-30 19:47 UTC

- AutoTrader strict downstream gate boundary tests now pass 26/26; Strategy evaluator crate passes 119/119. Tested limits include sample count/freshness, selected signal age, unallocated capital, risk/deep-book sizing, confidence sizing, stop validity and loss overlay count/window. No production gate changed; profitability/effective sample validation remain blocked behind the absent v3 source certificate.
- Scout/Orders React model/view tests pass 42/42 with source-backed times, horizon outcomes and path evidence visible; missing producer fields remain explicitly unavailable. The page no longer claims a genuine zero after a failed/empty bounded resolved retry.
- The slow Decision Funnel’s per-worker timeout defaults to 20s. An offline deterministic partial-coverage deadline test is in progress; production timeout/default is not changed pending that evidence. No runtime poll or deployment.
- Post-exit verification boundary: production lifecycle now invokes the actual due-sample worker once after controlled close, consumes a fresh sourced Paper quote, persists/restores the sample, marks restart continuity interrupted and confirms no Learning handoff before the 30m horizon (focused test 1/1). Full 100ms/500ms/1s/5s cadence, 60m horizon and remaining-strategy-horizon acquisition remain incomplete.

## Coordinator verification checkpoint — 2026-11-30 16:53 UTC

Additive update to the 713-row audit; this does not change the approved denominator or imply completion.

- The expanded PM/Paper/AutoTrader/Learning lifecycle now passes 1/1 through close, exact receipt, replay persistence and restart. Fixes cover maker-fill exit parameters, protective-exit reason attribution, timestamp order, PEx/PM mark-evidence interval metadata, and Learning’s invalid cross-epoch comparison. PM chronology, Learning chronology, protective attribution and linked Scout+trade gain tests each pass 1/1. The integrated fixture has no targeted Scout request/coverage transition, and asserts the resulting gain stays blocked; no accepted gain or promotion is claimed.
- Scout Resolved Outcomes now retries one open-only page using supported status ordering while preserving source/status/page. Scout and Orders focused tests pass 39/39; TypeScript and Prettier pass.
- Strategy Performance now gives evidence-specific unavailable reasons. Source audit confirms closed audit rows do not establish reconciled net P&L, win/loss classification, profit factor or risk-normalized expectancy; no such metrics were inferred. Model/view tests pass 17/17; TypeScript and Prettier pass.
- Reused bounded historical strict-entry diagnostics: 100 sampled cycles lacked candidate-coverage denominators; 80 jointly failed direction/strength, 10 passed direction but failed strength, and 10 passed both before downstream blocking. These are incomplete sampled diagnostics, not population rejection rates. Existing threshold sensitivity tests were reused; no threshold or gate was changed.
- Replay source inspection used `/tmp/v35-daily-strategy-audit-1h-runtime.json`: 82 daily strategy evaluation rows at one timestamp, 11 strategies/16 symbols, no direction/regime/raw-signal series. It cannot cover the requested bullish, bearish, sideways, volatile and quiet replay windows. Exact blocker and first-gate distance notes are in `sbe_ts-khs0.4`; multi-window historical acceptance remains open.
- The Decision Funnel typed reason chain now has a composed offline regression, `strategy_measurement_survives_autotrader_payload_and_funnel_persistence` (1/1): a structured Strategy rejection is built by AutoTrader, persisted through Insights, and retains its canonical reason and gate values.
- The expanded production AutoTrader→PM→Paper Exchange→Learning lifecycle passes 1/1, including restart-safe receipt/profile-snapshot propagation and an explicit blocked-gain result when the precomputed fixture has no Scout request/coverage transition. Existing linked Scout+trade positive-gain test passes 1/1 with exact identity, complete cost and positive effective-N checks; no synthetic output was added to production.
- The established React app `npm test` suite exited 0 after the current Scout and Strategy Performance changes. The count was not retained; focused suites remain 39/39 and 17/17 respectively.
- Refreshed quick preparation has no bundle/head blocker but remains REVIEW_REQUIRED: financial health is blocked by the evidence-size limit and Learning/feedback/profile/performance evidence is stale. Evidence: `/home/ronnie/.cache/sbe-diagnostics/preparation_report-ws5eotoe.json`. `just diff-check` passes.
- Continue row-by-row source and assertion mapping. Natural trade/gain evidence, full strict certification, complete financial intervals, runtime activation, visual/operator acceptance and target-hardware latency remain distinct acceptance gates.

## Historical coordinator verification checkpoint — 2026-11-30 14:50 UTC

This is an additive checkpoint, not completion of the 713-row audit. The approved denominator and original requirements remain unchanged.

- Offline Paper Exchange/AutoTrader/Position Management lifecycle test `production_entry_exit_persist_in_real_position_management_ledger_across_restart` passes with a deterministic clock, isolated stores, production protective-barrier exit, receipt reconciliation and restart recovery.
- The strict walk-forward negative test `strict_entry_fails_closed_without_validated_walk_forward_certificate` passes and now asserts the ordered fail-closed requirements. A positive strict certificate remains unproven because history/cost/search/holdout/independence lineage and its durable resolver are not complete. No gate or threshold was weakened.
- The bounded Learning source-census tests and replay-run persistence/readback tests pass for history/search coverage. Fee/currency/execution cost coverage remains Partial; source event coverage is not promoted to complete where durable counts or exact joins are absent.
- The focused Orders & Positions model/view tests pass 32/32. They cover resolved Scout rendering, accurate summary/page separation, pagination, worker errors and closed-position timestamps. The Scout UI tests separately pass 38/38 with TypeScript compilation. These are offline implementation checks, not deployed UI or natural Scout evidence.
- The deterministic Decision Funnel 67,299-row query passes its existing under-10-second bound (5.53 seconds); the 250,001-identity case fails closed to partial in 3.13 seconds. This does not prove the deployed API response time or resolve per-worker Scout latency attribution. 2026-11-30 21:50 UTC update: two optional temporary covering indexes were added to the bounded recent-opportunity table and the exact-count benchmark now asserts the inner snapshot call is below the 5-second React Insights request deadline. The latest targeted test completes in 2.38 seconds (`/home/ronnie/.cache/sbe-diagnostics/bounded-7_9cljxl.log`); index-budget, cap-failure, repeated-identity, and distinct source-identity tests pass 5/5. Independent review found no identity correctness issue; its worst-case index-byte concern is addressed by the 32MiB pre-index estimate guard. Earlier 2.35–2.66 seconds were cargo-test invocation durations, not separate inner-query measurements. A conservative 32MiB estimated-index-byte budget skips optional indexes for larger payloads; exact identity aggregation remains on the existing unindexed path. The full Insights run on modified source was interrupted after more than five minutes without completion; runtime latency and deployed acceptance remain open.
- Raw controlled SBE market inputs now pass through the actual Insights ingestion handler and Strategy live worker into the AutoTrader decision cycle in `controlled_raw_market_events_reach_live_worker_and_autotrader_classifier` (1/1); threshold boundary and stale/invalid negatives remain fail closed. The lifecycle order test separately proves deterministic PM/Paper entry, protective exit and reconciliation. Neither synthetic test establishes natural strict trades or accepted Learning promotion.
- Scout outcomes now include per-worker elapsed durations. The complete/partial/all-failed aggregation test and backward-compatible legacy Strategy result test pass, alongside Scout UI rendering tests. This enables future diagnosis of slow workers without repeated polling; no production duration observation was made.
- Newly split Learned Exit Policies (UI7-55..60) and Excursions (UI9-33..37) component suites pass 14/14 and 4/4 respectively. Their checklist rows now carry PARTIAL implementation/wiring/test evidence and linked Beads work; missing sensitivity, promotion-history, parameter-source and replay evidence remains explicitly unavailable. The existing NodeNext test resolver was corrected so UI7 tests can load the UI-platform TypeScript source from `.js` specifiers.
- Every matrix row now has an area-level Beads work-package association. These associations are coordination pointers, not proof of an exact implementation leaf or assignee; requirement-specific leaf ownership is still being reconciled under `sbe_ts-7eeb.13`.
- Strict reachability review found a cross-contract direction defect: daily long-only trend/breakout strategies did not reject bearish labels even though AutoTrader executes the signal direction. All 11 daily evaluators now reject that mismatched bearish candidate; 15 focused Strategy contract tests pass, including positive bullish cases, exploratory threshold behavior and live both-direction/range boundaries. Below/at/above signal-strength tests pass across all six live evaluators. Learned-profile normalization/default and override precedence tests also pass. AutoTrader strict eligibility remains blocked by incomplete walk-forward certification and retained current profile provenance remains unavailable.
- A persisted chronological What-if positive-path test found that the replay engine enforced its 1s pre-exit sampling rule on the 60s post-exit segment too. The phase-aware correction now passes persisted AutoTrader replay and Learning cadence boundary tests (1/1 each): pre-exit remains bounded to 1s, post-exit allows up to 120s, and larger gaps stay unavailable. The boundary fixture’s initial 120s rejection was due to its 30s observed horizon; setting the existing 30m horizon fixed the test without changing production guards.
- The Learning `feedback::tests` module passes 38/38. The deterministic exact-request Scout coverage plus reconciled-trade join accepts a gain in either event order only with positive effective-N change, complete costs, exact profile/opportunity/attempt and restart-safe persistence; negative cases stay blocked. This does not put synthetic evidence into production or prove natural profile promotion.
- Latest preparation report `/home/ronnie/.cache/sbe-diagnostics/preparation_report-3_zrisux.json` reports stale Learning/feedback/performance evidence and blocked financial health. Keep Strategy Performance values unavailable and financial intervals incomplete until independent evidence satisfies their contracts.
- Cached financial evidence remains unresolved: the 08:14 UTC snapshot is BLOCKED/non-atomic, while the 02:33 UTC reconciliation report is PROVISIONAL with execution rows reconciled but no matched portfolio intervals and null net-return fields. Strategy Performance and financial interval values must remain unavailable until authoritative independent evidence is complete.
- The existing offline financial snapshot contract suite passes 39/39; this is a contract test result, not portfolio interval reconciliation or a source-backed return series.
- No deployment, live API polling, runtime database/settings changes, dashboard-layout changes, or production Learning writes were performed for this checkpoint. Natural market and Scout outcomes remain separate acceptance gates.

## Classification and source keys

- **EXPLICIT**: stated in approved [`TRADING_IMPROVEMENTS.MD`](../src/rust/auto_trader/TRADING_IMPROVEMENTS.MD), current [`V35_UI_VIEW_PLAN.md`](./V35_UI_VIEW_PLAN.md), or approved mockup package/instructions.
- **DERIVED**: necessary for correctness, safety, provenance, recoverability, or truthful presentation of an explicit requirement.
- **PROPOSED**: useful extension without clear approved v35 authorization; excluded from approved completion denominators.
- **DEFERRED**: explicitly deferred; excluded from approved completion denominators.

Source references: **M** = full v35 master plan in `TRADING_IMPROVEMENTS.MD`, including its numbered §§1–16, Phase 0, integration/performance rules, canonical audits, waves and embedded UI chapter; **I** = mandatory cross-system integration and shared hot-path performance sections; **U** = approved UI view plan plus its incorporated master-plan widget sections and lifecycle/acceptance requirements; **Q** = `research/v35-ui-mocks/REFERENCE_QUALITY_REQUIREMENTS.md`; **H** = `research/v35-ui-mocks/START_HERE.md`; **B** = `research/V35_HANDOVER.md` plus `plan.md` for implementation evidence/context only; **D** = Beads records cited in the acceptance matrix. The mockup PNG/HTML contents are illustrative: requirements and static numbers defer to M/U/Q/H. Grafana deployment/per-symbol reliability is required separately from the nine React surfaces. Master §16 passive stop-loss optimization is deferred.

### Audit scope and denominator

This revision refines the existing baseline; it does not amend the master plan, approve new behavior, or waive any gate. Source mappings below distinguish requirements that are approved from review questions. Proposed/deferred rows remain outside the approved denominator. The original plan's express Step 0 setup is historical and complete; it is not an unfinished v35 feature.

**OKX spot leverage scope decision (open):** the approved plan calls for leverage constraints, collateral checks, and venue-supported leverage validation (I3, Phase 0, PS-03). I found no explicit approved requirement to add margin borrowing, leverage products, or leveraged execution for OKX spot. Constraint enforcement alone is not evidence of actual spot leverage capability. Actual OKX spot leverage support is therefore **SCOPE-QUESTION SQ-01**, outside the approved denominator pending operator decision; do not infer approval from PS-03 or claim the capability is accepted.

**Atomicity rule:** an ID is one independently answerable verification assertion. Shared infrastructure may satisfy several IDs, but each cross-reference remains separately evidenced; repeated concepts do not create extra denominator items. Existing IDs are retained where possible. New split requirements use suffixes or a new source-specific family. The matrix must have exactly one row per checklist ID, including out-of-denominator proposals/deferred rows.

### Reverse source-to-requirement map

| Approved source section / instruction | Checklist coverage |
|---|---|
| Master objective, invariants, ownership and Phase 0 canonical contracts | PH0-01–PH0-18; MD-01–MD-08; EL-04; CI-01–CI-10; PS-03; FA-01–FA-09; PR-01–PR-07 |
| Master §§1–5 (eligibility, profitability, learning, multi-timeframe allocation) | EL-01–EL-08; SE-01–SE-09; SC-01–SC-10; LE-01–LE-16; EN-01–EN-10; CA-01–CA-09; PS-01–PS-08; PA-01–PA-11 |
| Master §9 (correlation-aware portfolio decisions) | CR-01–CR-06; PS-04–PS-07; CA-01/05/08 |
| Master §§6–8, 10–14 (instrumentation, execution, exploration, forecasts, filtering, exits, learning, information value) | MM-01–MM-18; EO-01–EO-20; HD-01–HD-05; WF-01–WF-08; EX-01–EX-08; EG-01–EG-08; EN-11–EN-15; plus linked LE/CI IDs |
| Master §15 and §15.1–15.2 (profile-owned exit parameters, volatility-adjusted protection) | XP-01–XP-20; PH0-06/07/08/09/10/12/18; CI-08; MM-01–MM-18 |
| Master §16 (passive stop optimization, deferred) | XP-10; AD-05 (excluded; mandatory protective execution remains EO-13/HD-04/XP-08) |
| Master mandatory integration, performance, Waves 0–4 and cumulative gates | CI-01–CI-10; LT-01–LT-09; AC-01–AC-10; WG-00–WG-24 |
| Master canonical Wave 2 reconciliation gate and Section 4 audit checklist | FA-01–FA-22; LE-01–LE-16; EG-01–EG-08; AC-04; WG-10–WG-17 |
| Master UI mission/architecture/shared interaction/model contract and widgets 1–9 | UI1-01–UI1-18; UI2-01–UI2-62; UI3-01–UI3-53; UI4-01–UI4-40; UI5-01–UI5-48; UI6-01–UI6-26; UI7-01–UI7-60; UI8-01–UI8-40; UI9-01–UI9-37; UIX-01–UIX-30 |
| Current V35_UI_VIEW_PLAN and its authority/saved-view clarification | Same UI IDs; U outside-v35 screens and legacy preservation: AD-03/04 |
| Mockup package PNG/HTML/reference instructions | Visual target is informative only; behavior covered by U/Q/H IDs. Exact screenshot acceptance, widgets, expanded records, and dense/responsive states: UIX-05–UIX-12, AC-05/06; functional details: UI1–UI9 IDs |
| REFERENCE_QUALITY_REQUIREMENTS.md: platform boundary, density, each widget, data states, model lifecycle, responsive and visual acceptance | UIX-01–UIX-30; UI1–UI9 IDs; AC-05/06 |
| START_HERE.md: 03-positions first, nine views, excursions, actual browser review and operator approval | UI3-01–UI3-53; UI9-01–UI9-37; UIX-04–UIX-30; AC-05/06 |
| Subsequent operator-approved amendments in master plan (risk-adjusted analytics, Phase 0, reconciliation, cumulative gates) | PA-01–PA-11; PH0-01–PH0-18; FA-01–FA-22; WG-00–WG-24; see source map above |
| Subsequent operator-approved requirement requested in this audit: autonomous post-only/IOC entry selection objective | EO-08–EO-18 and EO-03–EO-07; SQ-01 explicitly records the separate unresolved OKX spot scope question |
| plan.md and V35_HANDOVER.md | Evidence/context only; no new requirements originate here. Status evidence is transcribed to the matrix without changing the denominator. |

Coverage note: this reverse map enumerates every top-level master section, the embedded UI subsection family, every approved widget, the mockup instructions, and later approved amendments. The master plan's embedded UI supersedes the earlier standalone UI plan where wording differs; no static mockup values become requirements. No requirement has been removed or weakened by this refinement.

#### Original master-plan section index

| Master section | Source topic | Checklist destinations |
|---|---|---|
| 1 | Strict entry starvation and exploratory fallback | EL-01–EL-08; EX-01/05/06; EN-01–EN-03; UI2-01–UI2-62 |
| 2 | Profit protection and fee accounting | XP-01–XP-02; XP-08–XP-09; FA-03/13/17/22 |
| 3 | Winning versus losing trades and risk-adjusted performance | SE-01–SE-03/06/09; PA-01–PA-11; UI7-10/13–16/41–54; UI5-23/47–48 |
| 4 | Scouting, learning and shared data integrity | SC-01–SC-10; LE-01–LE-16; EG-01–EG-08; CI-03/05/06/08 |
| 5 | Multi-timeframe strategies and dynamic allocation | SE-04/05/08; CA-01–CA-09; PS-01–PS-03/07; CR-01/03/04; UI6-01–UI6-26 |
| 6 | Instrumentation and UI consolidation | MD-01–MD-08; MM-01–MM-18; LT-01–LT-09; UI1–UI9; UIX-01–UIX-30; AD-01/02 |
| 7 | Post-only entry revalidation | EO-01–EO-02/11/20; EO-17–EO-18 |
| 8 | Repeated exploration and cooldown | EX-02–EX-04/07; PH0-03/04; UI2-22 |
| 9 | Correlation-aware portfolio decisions | CR-01–CR-06; PS-04–PS-07; CA-01/05/08 |
| 10 | Expected net edge and predictive profitability | EN-01–EN-04/09/10/13; SE-07/08; EO-09/19 |
| 11 | Entry filtering and automated parameter optimization | EN-05–EN-08/11/12/14/15; EO-03–EO-08/15–EO-20; WF-02/03/06 |
| 12 | Early exits and holding duration | HD-01–HD-05; XP-08/20; MM-01–MM-18; WF-01–WF-08 |
| 13 | Learning, promotion and active evidence acquisition | LE-01–LE-16; EG-01–EG-08; EN-07–EN-15; EO-10/12/15–EO-19; XP-11–XP-20; CI-08 |
| 14 | Exploration efficiency | EX-01/05/06; SC-02/03/06; CA-03 |
| 15 and 15.1 | Autonomous profile-owned exit parameters | XP-01–XP-09/11–XP-20; HD-03/05; MM-01–MM-18; WF-01–WF-08; PH0-06/09/18 |
| 15.2 | Volatility-adjusted protection | XP-07/19; PS-02/03; MM-01–MM-18; WF-02/06 |
| 16 | Passive stop-loss execution (deferred) | XP-10; AD-05; mandatory hard protection remains EO-13/20, HD-04, XP-08 |

The ranges intentionally cross-reference shared evidence once; they do not duplicate denominator items. Additions requested by the operator are identified on their own rows and connected to the originating master section or marked as a scope question.

## 1. Market data freshness, continuity and provenance

- [ ] **MD-01 [EXPLICIT, M6/I]** Preserve market event source, exchange, instrument, event identity, event time and receipt time through downstream signal/decision records.
- [ ] **MD-02 [EXPLICIT, M6/U2]** Attach or link decision-time price, bid/ask, source and book freshness to candidate explanations.
- [ ] **MD-03 [DERIVED, I]** Distinguish stale, missing, delayed, invalid, gapped, reconnecting and fresh data; do not collapse unknown into zero/current.
- [ ] **MD-04 [EXPLICIT, M6]** Measure feed subscription, latest book/trade age, invalid events, gaps, reconnects and per-symbol worker heartbeat/last decision/error in Grafana.
- [ ] **MD-05 [DERIVED, I]** Preserve source identity and cursor/epoch across reconnects and restart; reject duplicate or regressing source events where monotonicity is required.
- [ ] **MD-06 [EXPLICIT, M10/M13]** Keep forecast freshness, horizon, uncertainty, calibration and outcome provenance with market-derived predictions.
- [ ] **MD-07 [DERIVED, U]** Show stale/missing market context and acquisition/valuation timestamp in UI drill-downs without fabricating a mark.
- [ ] **MD-08 [EXPLICIT, M6]** Measure telemetry gaps/drop counts/backpressure and avoid silently discarding authoritative execution/evidence events.

## 0. Phase 0 canonical identity, contracts and ownership

- [ ] **PH0-01 [EXPLICIT, M/I]** Freeze canonical event identity, event kind, UTC occurred/observed timestamps, source/service ownership and `schema_version` for new canonical records.
- [ ] **PH0-02 [EXPLICIT, M/I]** Keep existing StrategyMarketSignal, StrategySignal, diagnostic JSON and FeedbackEvent wire contracts unchanged until separately reviewed, migrated and tested.
- [ ] **PH0-03 [EXPLICIT, M/I]** Define stable, distinct `opportunity_id`, `episode_id`, decision correlation identity and reservation-scoped trade identity.
- [ ] **PH0-04 [EXPLICIT, M/I]** Define reset-generation and retry semantics for opportunity/episode identity, including supported completed-stop reset and explicitly unsupported reset cases.
- [ ] **PH0-05 [EXPLICIT, M/I]** Define canonical decision identity and preserve source, eligibility/reason, mode, execution policy, decision timestamp and provenance links.
- [ ] **PH0-06 [EXPLICIT, M/I]** Define immutable profile identity/version/hash separately from the Learning profile key and preserve complete parameter-map hashing rules.
- [ ] **PH0-07 [EXPLICIT, M/I]** Define authoritative order, fill, trade identities, parent/partial-fill links, signed quantity, positive price, absolute notional and explicit quote currency.
- [ ] **PH0-08 [EXPLICIT, M/I]** Define lifecycle metadata propagation from reservation through resting-maker, VWAP/TWAP, protective and ordinary exit fills.
- [ ] **PH0-09 [EXPLICIT, M/I]** Define fee/cost sign, currency, producer/version semantics, rebate ambiguity, conversion-once rule and net P&L/return denominators.
- [ ] **PH0-10 [EXPLICIT, M/I]** Define eligibility, excluded/quarantined/unknown and terminal lifecycle states; missing identity/provenance is not inferred.
- [ ] **PH0-11 [EXPLICIT, M/I]** Define backward-compatible readers/migrations for legacy rows and absent optional lifecycle fields without fabricating identities.
- [ ] **PH0-12 [EXPLICIT, M/I]** Assign one authoritative writer and owner to each event/entity/service contract, including read-projection-only UI ownership.
- [ ] **PH0-13 [EXPLICIT, M/I]** Record single-writer assumptions and explicitly identify where cross-process serialization/CAS or durable-before-response is not established.
- [ ] **PH0-14 [EXPLICIT, M/I]** Freeze deterministic integration harness boundaries, fixtures, controlled clocks/seeds, expected outcomes and known baseline failures.
- [ ] **PH0-15 [EXPLICIT, M/I]** Maintain a requirement-to-test matrix with named owners, fixtures, expected outcomes, CI result and independent review for critical assertions.
- [ ] **PH0-16 [EXPLICIT, M/I]** Freeze dependency-specific contracts without making Phase 0 a blanket blocker for independent work.
- [ ] **PH0-17 [EXPLICIT, M/I]** Define reservation identity and atomic create/retry/release authority across fills, cancellation, closure and restart.
- [ ] **PH0-18 [EXPLICIT, M/I]** Define canonical profile, fee, source cursor/epoch and lifecycle identity joins needed for reconciliation and feedback; unresolved joins remain unknown/quarantined.

## 2. Strategy evaluation across symbols, directions, regimes and horizons

- [ ] **SE-01 [EXPLICIT, M1/M3]** Attribute evaluations and outcomes by strategy, symbol, direction, regime, strength and evidence source.
- [ ] **SE-02 [EXPLICIT, M3/M10]** Evaluate features including flow/book imbalance, VWAP, momentum, trend, volatility, spread, liquidity, aggressor cost, fill delay, holding duration and exit reason.
- [ ] **SE-03 [EXPLICIT, M3/M10]** Measure forward outcomes at applicable 10s, 30s, 1m, 5m, 15m, 30m, 1h and justified daily horizons.
- [ ] **SE-04 [EXPLICIT, M5]** Evaluate 15m/1h/4h and daily strategy variants, higher-timeframe alignment, regimes, frequency, holding, drawdown and capital/time efficiency.
- [ ] **SE-05 [EXPLICIT, M5]** Apply BTC regime gates only to the explicitly enumerated strategy family; preserve ungated strategies and fail closed when a required regime is absent.
- [ ] **SE-06 [DERIVED, M3]** Keep direction, timeframe, strategy/profile version and strict/exploratory cohort definitions stable through replay and reporting.
- [ ] **SE-07 [EXPLICIT, M10]** Validate prospective profitability forecasts against realized subsequent outcomes and simple baselines; separate endpoint, threshold crossing and current-position P&L.
- [ ] **SE-08 [DERIVED, I]** Avoid look-ahead: only evidence available at the decision timestamp may influence that decision or its replay.
- [ ] **SE-09 [EXPLICIT, M3]** Distinguish predictive entry defects from execution, fill-delay, exit and cost effects.

## 3. Strict trading eligibility and positive-path reachability

- [ ] **EL-01 [EXPLICIT, M1]** Trace strict eligibility gates and quantify pass/fail, shortfall and reason by strategy, symbol and regime. Retained Learning decision snapshot captured 2026-11-30 04:17 UTC covers 68 active profiles: 66 have only v2 completed-outcome aggregates, 2 have no walk-forward evidence, and none has a resolver-backed exact v3 scope. Across the six Scout strategies, 54/66 profiles meet the raw 10-sample minimum, but only 11/66 meet effective n≥10; 0/68 strictly qualify. Every present row is history Partial, cost/search Unknown, folds 0, holdout NotValidated/duration unavailable. The source is now ~30h old and all 66 present rows exceed the configured 24h age bound as of analysis, so this is retained-state quantification, not a live denominator.
- [ ] **EL-02 [EXPLICIT, M1/M13]** Diagnose whether sparse strict entries result from true edge, restrictive configuration, missing/stale evidence, broken ingestion or failed profile promotion. The retained snapshot cannot satisfy strict qualification, but does not show market-history insufficiency for every profile: 54/66 have ≥10 raw outcome clusters and 11/66 have ESS≥10. The decisive retained blockers are missing v3 exact-context certificates, Partial history, Unknown costs/search, no folds and no validated holdout; actual available contiguous history days are not exposed. The paired replay route had zero persisted runs and no production caller; it is now triggered at startup and after coalesced newly accepted Scout outcomes. Gap-scheduler/requeue/route tests pass. Retained evidence-request counters (2026-11-30 03:38 UTC) show 2,483 pending, 224 dispatched, 6 failed, 0 completed, but omit request scopes, so profile-level targeting and natural completion remain unverified. No thresholds changed.
- [x] **EL-03 [DERIVED, I]** Demonstrate deterministic positive-path reachability from valid signal through the exact persisted Learning certificate, public snapshot, Strategy adaptation, AutoTrader resolution, strict eligibility/allocation, reservation, Paper/PM order/fill, protection, exit, fee settlement, independent reconciliation, Learning feedback and restart. The existing lifecycle test now uses Learning test-support output and production resolver paths; AutoTrader lifecycle test passes 1/1. Natural evidence, deployment and runtime acceptance remain separate.
- [ ] **EL-04 [DERIVED, I]** Preserve hard risk, capital, exposure, loss, leverage, position-count and operational vetoes on strict and exploratory paths.
- [ ] **EL-05 [EXPLICIT, M1/M11]** Include strength bands (including 0.300) and missed eligible/near-threshold candidates without equating gate pass counts to executed trades.
- [ ] **EL-06 [EXPLICIT, U2]** Funnel stages use actual producer populations and disclose denominators, stage reconciliation, unavailable/truncated groups and non-monotonic populations.
- [ ] **EL-07 [DERIVED, I]** Test both positive and negative decisions; do not let mocks bypass production eligibility or risk logic.
- [ ] **EL-08 [EXPLICIT, M5]** Preserve distinct eligibility contracts for required BTC-regime-gated and non-gated strategies; do not treat unsupported Donchian probes as validated variants.

## 4. Exploratory trading, cooldown and information value

- [ ] **EX-01 [EXPLICIT, M1/M14]** Permit continuously sized Paper exploration from the outset when justified by signal and available evidence; retain the configured exploratory/operator ceiling and all hard safety gates, and keep exploratory outcomes distinct from fully validated trading.
- [ ] **EX-02 [EXPLICIT, M8]** Reuse opportunity episode identity and distinguish emergence, continuation, invalidation and reset.
- [ ] **EX-03 [EXPLICIT, M8]** Prevent repeated exploration of unchanged opportunities and quantify duplicated evidence and avoided costs.
- [ ] **EX-04 [EXPLICIT, M8]** Evaluate the existing 2-minute post-stop cooldown and meaningful reset criteria empirically; do not increase it arbitrarily.
- [ ] **EX-05 [EXPLICIT, M14]** Allocate exploration by incremental information value; scout first when suitable and justify live execution information cost.
- [ ] **EX-06 [EXPLICIT, M14]** Cap exploratory fees, losses and exposure; record rejected context and subsequent movement.
- [ ] **EX-07 [DERIVED, I]** Test repeated, reset, invalidated and post-stop sequences deterministically, including restart and deduplication.
- [ ] **EX-08 [DERIVED, U]** Label exploratory decisions and results consistently in funnel, orders, execution, learning and performance views.

## 5. Scout assignment, simulation, execution and outcomes

- [ ] **SC-01 [EXPLICIT, M4/M13]** Assign Scout research to explicit strategy/symbol/timeframe/direction/regime/strength evidence gaps, with priority and resource bounds.
- [ ] **SC-02 [EXPLICIT, M4/M14]** Reuse existing Scout/replay/paper infrastructure; do not create a duplicate execution engine.
- [ ] **SC-03 [EXPLICIT, M4]** Simulate realistic executable prices, fills, fees, slippage and partial/missed fills; label simulation assumptions and coverage.
- [ ] **SC-04 [DERIVED, I]** Keep Scout lifecycle identity, source event, assignment, profile/version, attempt, outcome and exclusion reason durable and joinable. Backend persistence evidence is partial: Strategy tests `durable_scout_outcome_closes_cached_open_report_without_duplicate_row` and `failed_scout_outcome_persistence_keeps_cached_and_durable_instance_open` cover durable-before-publication, refresh deduplication and failure atomicity; natural cross-worker joins remain unverified.
- [ ] **SC-05 [EXPLICIT, M13]** Track assigned/opened/completed/evaluated/accepted/excluded Scout outcomes and effective gain separately from raw activity. Learning request status totals are computed over the full filtered durable set before the 100-row cap and survive SQLite restart/filtering (`evidence_request_status_totals_survive_restart_and_respect_filters_before_cap`; `evidence_request_status_totals_include_rows_omitted_from_first_page`). Strategy outcome report refresh/durable closure is covered by `durable_scout_outcome_closes_cached_open_report_without_duplicate_row`. These are partial source contracts; they do not establish natural assignment/completion or accepted/excluded Learning outcome counts.
- [ ] **SC-06 [EXPLICIT, M4/M13]** Compare Scout outcomes with comparable AutoTrader observations without merging financial or statistical populations.
- [ ] **SC-07 [EXPLICIT, U3/U7/U8]** Scout positions/outcomes appear only in explicit simulated Scout modes; exclude their balances and simulated profits from financial portfolio totals.
- [ ] **SC-08 [DERIVED, I]** Verify every configured worker/strategy population and expose incomplete fanout, timeout, filtering or failure rather than dropping responders.
- [ ] **SC-09 [EXPLICIT, M13]** Scout scheduling survives restart, deduplicates work, bounds retries, respects market availability and resolves or reports blockers. Source fix for screenshot defect: Insights now marks durable active path registrations incomplete when the database opens, because their per-process ScoutPathAccumulator cannot be resumed; samples and identity are retained. At cap it expires paths under the existing seven-day rule, evicts inactive rows, then already-incomplete/truncated active rows; complete current-process paths remain fail-closed. registration_bound_reclaims_only_expired_or_incomplete_active_paths, registration_bound_atomic_retry_survives_database_restart, and scout_path_recovery_is_idempotent_and_bounded pass; full Insights suite passes 163/163 with --test-threads=1. Scoped rustfmt and just diff-check pass. This repairs restart-induced writer starvation; overall SC-09 remains partial for broader schedule/retry/market-availability acceptance and runtime activation.
- [ ] **SC-10 [DERIVED, I]** Confirm completed Scout evidence changes effective coverage or closes a gap only after accepted provenance/validation; activity alone is not evidence gain.

## 6. Learning ingestion, optimisation, validation, promotion and demotion

- [ ] **LE-01 [EXPLICIT, M4/M13]** Ingest actual attributable outcomes with source, mode, profile/version, opportunity and lifecycle lineage.
- [ ] **LE-02 [EXPLICIT, M13]** Reconcile signal total/directional/neutral/costed counts, legacy missing fields and execution assumptions without double counting overlapping markouts.
- [ ] **LE-03 [EXPLICIT, M13]** Evaluate 45% positive-rate gate, 0.05 learning rate, rewards, bounds, decay and update frequency; preserve profitable low-hit-rate cases.
- [ ] **LE-04 [EXPLICIT, M13]** Validate candidates by net expectancy, payoff, profit factor, independent effective samples, confidence, freshness, out-of-sample performance and execution quality.
- [ ] **LE-05 [EXPLICIT, M13]** Use hierarchical fallback/shrinkage only with sufficient independent evidence; bound model degrees of freedom and parameter/allocation update magnitude.
- [ ] **LE-06 [EXPLICIT, M13]** Version profiles and decision snapshots; record candidate, validation, promotion/rejection/demotion reason and parameter history.
- [ ] **LE-07 [EXPLICIT, M13]** Demote deteriorating production profiles using rolling/out-of-sample stability evidence and bounded hysteresis.
- [ ] **LE-08 [EXPLICIT, M13]** Detect gaps by decision context, including no-sample strategies, missing history/warmup, stale walk-forward, forecast calibration, signal performance and rejected outcomes.
- [ ] **LE-09 [EXPLICIT, M13]** Prioritize acquisition by information value, blocked decision, uncertainty, freshness and capacity; avoid redundant correlated samples.
- [ ] **LE-10 [EXPLICIT, M13]** Request supported backfills, recover workers, schedule scouts/walk-forward, deduplicate jobs, bound retries and respect market/resource availability. Insights ingestion implementation PASS for screenshot cap overflow: database reopen marks old active registrations capture-incomplete when volatile accumulators are lost; identity/samples remain retained, seven-day expiry/cap preserved, and complete current-process overflow remains fail-closed. Restart/reclaim tests and full Insights 163/163 serial pass; runtime activation remains unverified. Learning restart implementation PASS: persisted Running requests recover to Pending after existing exponential backoff when attempts remain, or Failed at the cap; identity/provenance is unchanged, expired/stale-profile requests fail closed, and stale/duplicate completions cannot overwrite recovered state. Coordinator integration verifies the recovered request plus a new gap dispatch, both exact-profile Scout feedback completions, and reconciled trade gain correlation. Learning test-support suite passes 241/241 serial; the coordinator restart integration passes 1/1. The exact persisted Learning certificate→AutoTrader strict allocation/execution/reconciliation/Learning feedback/restart test passes 1/1 (16.39s). Natural evidence and post-activation scheduling remain separate acceptance.
- [ ] **LE-11 [EXPLICIT, M13]** Validate and ingest returned evidence with provenance; reassess decisions and gaps, and stop/reduce collection when evidence is sufficient, including negative evidence.
- [ ] **LE-12 [DERIVED, I]** Persist/recover gap and job state idempotently; detect stalled collection, failed ingestion, expiry and incomplete worker populations. Partial backend evidence: `evidence_request_status_totals_survive_restart_and_respect_filters_before_cap` verifies durable status recovery and exact filtered totals; Strategy `durable_scout_outcome_closes_cached_open_report_without_duplicate_row` and `failed_scout_outcome_persistence_keeps_cached_and_durable_instance_open` verify outcome persistence/idempotent projection and fail-closed write handling. Stalled-job expiry and complete worker populations remain unverified.
- [ ] **LE-13 [EXPLICIT, M13]** Require every enabled strategy to have sufficient qualified evidence or an explicit gap/acquisition plan/blocker.
- [ ] **LE-14 [DERIVED, M4]** Prove accepted outcomes affect subsequent Learning state and eligible decisions; prove promoted profile reaches consuming AutoTrader/Strategy behavior. Deterministic public-handler tests now pass 1/1 each for `learning_stream_delivers_typed_assignment_and_correlates_worker_result` (targeted request/assignment→Scout result→accepted reconciled Learning gain) and `paired_scout_promotion_is_consumed_by_a_subsequent_strategy_decision` (paired promotion changes a later Strategy decision); `feedback::tests` passes 40/40. Fixed gain linking that lost an exact request because Scout handling marked it completed before gain recording. Natural gain, source-backed strict certification, AutoTrader acceptance and rendered UI remain open; this row stays incomplete.
- [ ] **LE-15 [EXPLICIT, U8]** UI distinguishes raw/effective samples, work activity, accepted gains, promotion and subsequent reconciled performance.
- [ ] **LE-16 [EXPLICIT, M13]** Preserve chronological isolation, holdout, walk-forward refresh, confidence and independent-sample safeguards; no UI research auto-promotes. Scheduler verification 2026-12-01: ScoutCoordinator::serve wakes on durable accepted nonduplicate ScoutOutcome and calls scout_paired_return_stream, which pages complete outcomes/search/instances, adds PM portfolio intervals, derives exact profile coverage, selects rolling-origin families, builds v3 certificates and calls finalize_scout_replay to persist the run. automatic_scout_replay_scheduler_runs_and_persists_full_producer_pipeline exercises startup and feedback-triggered cycles, observes every source population fetched twice, and reloads the finalized Learning run with source coverage, rolling-origin and certificate fields after restart. The fixture has empty source populations and emits no validated certificate; the separate exact positive Learning producer/restart fixture proves nonempty certificate generation. Natural source coverage and qualification remain open.

## 7. Entry threshold, strength, timing and predictive edge optimisation

- [ ] **EN-01 [EXPLICIT, M10]** Estimate expected net edge after fees, spread, slippage and execution uncertainty without double counting.
- [ ] **EN-02 [EXPLICIT, M10]** Do not treat strength/VWAP as expected return; show edge, costs, confidence and gates.
- [ ] **EN-03 [EXPLICIT, M10]** Require sufficient validated net edge for production; allow only bounded evidence-led exploratory exceptions.
- [ ] **EN-04 [EXPLICIT, M10/M11]** Validate forecast horizons, downside, calibration and discrimination against actual outcomes and simple baselines.
- [ ] **EN-05 [EXPLICIT, M11]** Compare entry threshold candidates on paired/versioned baselines using scouting and walk-forward; quantify opportunities gained/missed, losses avoided, fees, frequency, downside and coverage.
- [ ] **EN-06 [DERIVED, I]** Distinguish full signal recomputation from fixed-direction gate replay; gate pass counts are not trade outcomes.
- [ ] **EN-07 [EXPLICIT, M13]** Generate and rank threshold/strength candidates only inside configured bounds with effective evidence and holdout validation.
- [ ] **EN-08 [DERIVED, M13]** Complete parameter chain: acquire and persist input evidence → ingest → candidate generation → chronological evaluation → validation → promotion → versioned publication → AutoTrader consumption → actual gate decision → attributed outcome feedback.
- [ ] **EN-09 [EXPLICIT, M10]** Unreliable or stale forecasts cannot silently influence production decisions; trigger evidence acquisition where appropriate.
- [ ] **EN-10 [DERIVED, I]** Revalidate remaining net edge at the actual decision/submission point and fail safely when evidence is missing or stale.
- [ ] **EN-11 [EXPLICIT, M11/M13]** Learn, validate and consume entry strength threshold as an individually identified parameter with its own evidence-to-decision-feedback chain.
- [ ] **EN-12 [EXPLICIT, M11/M13]** Learn, validate and consume entry timing/window as an individually identified parameter with its own evidence-to-decision-feedback chain.
- [ ] **EN-13 [EXPLICIT, M10/M13]** Learn, validate and consume forecast horizon selection as an individually identified parameter with its own evidence-to-decision-feedback chain where a forecast consumer is enabled.
- [ ] **EN-14 [EXPLICIT, M11/M13]** Learn, validate and consume supported entry-filter thresholds individually; each filter's evidence, candidate, holdout, publication, actual decision and outcome feedback must be traceable.
- [ ] **EN-15 [DERIVED, M11/M13]** Preserve separate parameter IDs, bounds, version/provenance and feedback for distinct entry parameters; a shared profile promotion does not substitute for verifying each parameter chain.

## 8. Execution optimisation, including post-only versus IOC

- [ ] **EO-01 [EXPLICIT, M7]** Revalidate resting post-only orders within existing 5-minute timeout against strength, aligned flow, VWAP, regime, net edge and original opportunity.
- [ ] **EO-02 [EXPLICIT, M7]** Cancel invalidated orders with reason and handle partial fill, races, transient fluctuations, stale data and rate limits.
- [ ] **EO-03 [EXPLICIT, M11]** Learn fill probability, queue uncertainty and conditional post-fill return/adverse selection using observed fills and misses.
- [ ] **EO-04 [EXPLICIT, M11]** Include unfilled opportunities and sensitivity bounds; market touch alone is not a fill.
- [ ] **EO-05 [EXPLICIT, DERIVED]** Learning consumes successful-fill, unsuccessful-order and partial-fill outcomes with stable order/fill lineage.
- [ ] **EO-06 [EXPLICIT, DERIVED]** Measure fill probability, time to first/completed fill, maker/taker fees, spread, slippage and adverse selection.
- [ ] **EO-07 [EXPLICIT, DERIVED]** Evaluate missed profitable opportunities and losses/fees avoided through non-fills on a defined eligible cohort and counterfactual window.
- [ ] **EO-08 [EXPLICIT, DERIVED]** Compare post-only versus IOC, passive price offsets, order wait durations and post-only-to-IOC fallback.
- [ ] **EO-09 [DERIVED, M10/M11]** Include signal decay, capital reservation/opportunity cost, partial execution and uncertainty in net expectancy per opportunity.
- [ ] **EO-10 [EXPLICIT, M13]** Publish only validated execution parameters and exact profile/version/provenance.
- [ ] **EO-11 [DERIVED, I]** AutoTrader consumes learned execution parameters, revalidates remaining net edge, applies mandatory risk/venue constraints and emits the actual selected policy.
- [ ] **EO-12 [DERIVED, I]** Feed terminal execution outcomes back to Learning and verify next candidate/decision deterministically offline.
- [ ] **EO-13 [EXPLICIT, I]** Emergency protective exits retain priority over entry and background work; no learned entry policy can weaken them.
- [ ] **EO-14 [EXPLICIT, U4]** UI separates terminal lifecycle outcomes, overlapping lifecycle counts, cost coverage, order price-distance and observed versus simulated opportunity cost.
- [ ] **EO-15 [EXPLICIT, M7/M11; OPERATOR-APPROVED REQUIREMENT]** Autonomous entry policy selects post-only versus IOC per eligible opportunity using validated expected net outcomes; compare both policies on the same eligible cohort.
- [ ] **EO-16 [EXPLICIT, M7/M11; OPERATOR-APPROVED REQUIREMENT]** Passive entry price offset is a distinct bounded policy parameter, versioned with its evidence, validation, publication, consumer decision and outcome feedback.
- [ ] **EO-17 [EXPLICIT, M7/M11; OPERATOR-APPROVED REQUIREMENT]** Entry order lifetime/wait duration is an independently bounded, learned/validated parameter with evidence-to-decision feedback and venue/risk constraints.
- [ ] **EO-18 [EXPLICIT, M7/M11; OPERATOR-APPROVED REQUIREMENT]** Post-only expiry/fallback to IOC is an independently validated policy decision with explicit conditions, cost/edge revalidation and terminal outcome feedback.
- [ ] **EO-19 [DERIVED, M7/M11; OPERATOR-APPROVED REQUIREMENT]** Optimize net expectancy per eligible opportunity, including non-fills, partials, costs, adverse selection, signal decay and reservation opportunity cost; fill rate alone is not the objective.
- [ ] **EO-20 [DERIVED, I/M11]** Preserve hard risk, venue support, capital/exposure/loss/leverage constraints and mandatory protective execution regardless of learned entry policy; learned entry policy cannot delay or weaken protective exits.

## 9. Exit optimisation (SL, TP, trailing, breakeven, profit protection)

- [ ] **XP-01 [EXPLICIT, M2/M15]** Account entry costs and estimated/actual exit costs, maker/taker classification, partial fills and conversions exactly once in net protective decisions.
- [ ] **XP-02 [EXPLICIT, M2]** Validate that profit protection activation truly locks positive net profit; explicitly investigate the 0.18% estimated round-trip versus 0.15% activation discrepancy.
- [ ] **XP-03 [EXPLICIT, M15]** Global settings define hard risk limits; they are not universal per-trade learned protective distances.
- [ ] **XP-04 [EXPLICIT, M15]** Trace learned/profile-owned SL, TP, trailing activation/distance, breakeven, profit-protection activation/giveback, fallback and active barrier through versioned consumption.
- Selector sub-acceptance for XP-01/XP-04 verified 2026-12-01 under `sbe_ts-c7ag.5.2.2`: `select_exit_policy_from_samples` ranks candidates from complete executable quote-path net returns using finite sample mean/std; unavailable or zero variance cannot score, and mean is only a tie-breaker. Chronological newest-quarter holdout, fee attribution/input validation, independent-reconciliation promotion blockers and downstream safety gates remain intact. Focused test `candidate_training_score_uses_net_quote_path_risk_adjustment` passes 1/1. Source: `src/rust/learning/src/exit_policy.rs` (selector, `score_with_hold_duration`, and test). The broader XP-01/XP-04 rows remain open for their remaining execution-cost, profile-consumption and runtime acceptance.
- [ ] **XP-05 [DERIVED, M15]** For each exit parameter, distinguish hardcoded bootstrap, operator-configured, learned-but-not-consumed, learned-and-consumed, validated fallback and mandatory safety override.
- [ ] **XP-06 [EXPLICIT, M15]** Apply profile parameter precedence correctly and disclose fixed bootstrap defaults versus learned values; strategy may explicitly disable fixed SL/TP.
- [ ] **XP-07 [DERIVED, I]** Validate units, bounds, sign, rounding, profile version and precedence at producer, persistence, publication and consumer boundaries.
- [ ] **XP-08 [EXPLICIT, M12/M15]** Test protection trigger versus executable net result and prevent concurrent exits from over-closing positions.
- [ ] **XP-09 [EXPLICIT, U3/H]** Show effective protection and provenance; never display inactive fixed thresholds as effective on signal-managed positions.
- [ ] **XP-10 [DEFERRED, M16]** Passive stop-loss execution optimization is deferred; preserve required hard protective execution and do not count deferred optimization toward v35 completion.
- [ ] **XP-11 [EXPLICIT, M15]** Learn, validate and consume stop-loss distance as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-12 [EXPLICIT, M15]** Learn, validate and consume take-profit distance as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-13 [EXPLICIT, M15]** Learn, validate and consume trailing activation threshold as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-14 [EXPLICIT, M15]** Learn, validate and consume trailing distance as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-15 [EXPLICIT, M15]** Learn, validate and consume breakeven activation as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-16 [EXPLICIT, M15]** Learn, validate and consume breakeven offset as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-17 [EXPLICIT, M15]** Learn, validate and consume profit-protection activation as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-18 [EXPLICIT, M15]** Learn, validate and consume profit-protection giveback as a distinct profile parameter with its own evidence-to-decision-feedback chain.
- [ ] **XP-19 [EXPLICIT, M15]** Learn, validate and consume volatility-adjusted protective distance as a distinct profile parameter with its own evidence-to-decision-feedback chain where supported by §15.2.
- [ ] **XP-20 [EXPLICIT, M15]** Learn, validate and consume maximum holding duration as a distinct profile parameter with its own evidence-to-decision-feedback chain; cross-reference HD-03/HD-08.

## 10. Holding duration, signal decay and early exits

- [ ] **HD-01 [EXPLICIT, M12]** Evaluate early exits for flow reversal, weakening strength, invalidated VWAP, regime change and lost remaining edge.
- [ ] **HD-02 [EXPLICIT, M12]** Analyze time to profit, MFE, signal decay, recovery and holding duration.
- [ ] **HD-03 [EXPLICIT, M12/M15]** Evaluate validated forecasts and maximum hold/early-exit parameters against net outcomes and risk.
- [ ] **HD-04 [EXPLICIT, M12]** Evaluate bounded post-only non-emergency exits with IOC fallback; retain hard IOC stops.
- [ ] **HD-05 [DERIVED, I]** Persist actual exit decision, trigger, policy/profile, execution result, fees and outcome for subsequent Learning feedback.

## Excursion continuation checkpoint — 2026-12-01

- The fee-complete composed lifecycle passes with two concurrent same-symbol positions: fee-lineaged pre-exit quotes and immediate, 60-minute and 120-minute post-exit paths traverse AutoTrader durable pages, Learning hydration, SQLite insertion and outbox acknowledgments. Learning consumes revision 1 at 60m before the 120m window completes, then revision 2 replaces the same event; effective samples remain deduplicated. The test verifies source-costed net extrema, shared market/fee requests, distinct per-position paths and SQLite restart recovery. Adaptive page sizing preserves cursors under Learning's 512 KiB limit; a single oversized quote fails closed. Focused test: `production_post_exit_worker_delivers_short_then_long_horizon_revisions` (1/1).
- Closed-position observation horizon now extends to remaining validated maximum-hold duration (minimum 60 minutes, capped at 30 days). Cadence is 60s through 60m and 120s afterward. Controlled-clock schedule validation reaches exactly 30 days under the Learning 32,768-row limit; explicit per-sample, per-tracker and aggregate byte caps are enforced. Concurrent two-position lifecycle and restart are verified; the maximum-horizon schedule is verified without waiting in real time. A full 30-day data-volume persistence run is not performed.
- Learning now captures timestamped quote-to-USD FX references and uses executable FX sides for account-currency policy metrics. A source-complete 40-event cohort changes optimizer output, passes the existing validation gates, and returns a profile-scoped policy. A new cross-crate AutoTrader lifecycle test obtains that exact snapshot through Learning's test-support optimizer handler, applies it through AutoTrader's production snapshot consumer, persists/restores the policy through SQLite, and verifies a subsequent strategy decision uses its parameters and provenance. A second fee/FX-complete holdout-reversal cohort is rejected by Learning and leaves AutoTrader without a policy; its next decision retains baseline exit parameters. The focused composed test passes.
- Fleet-wide coverage is now exposed as a bounded count-only AutoTrader activity aggregate and reconciles canonical closed trades, missing-data reasons, path eligibility, extended observation state, and Learning ingestion buckets. Historical authoritative backfill is implemented for the safely recoverable completed replay-context cohort; trades without authoritative evidence remain explicitly unavailable. Broader runtime population/deployment verification remains separate. Per-position Learning ingestion status is projected in Closed Position details with explicit missing-record reason. Intermittent trailing-barrier failure was not reproduced and is not being pursued. Deployed UI verification remains pending manual deployment.

## 11. Lifetime MFE/MAE and extended post-exit excursions

- [ ] **MM-01 [EXPLICIT, M6]** Capture gross/net MFE/MAE, immutable initial risk and R, profit capture versus positive executable net MFE, giveback/loss, time-to-extremes/first-profit and signal at decision/submission/fill/holding. Implementation evidence: event and sampled paths use long bid/short ask; samples now retain the contemporaneous signed size, entry basis, remaining entry fees, realized partial P&L and total entry notional. Net extrema use only exact path fee schedule attribution and fail closed when size/cost lineage is absent. Extrema timestamps, time-to-extrema/first positive return, realized net return, capture and giveback are carried in the persisted lifetime summary. Deterministic positive/loss/partial-size fixture and interrupted-path negative pass; real strict lifecycle now persists and projects its canonical path values. Still partial for complete multi-fill/multi-strategy outcome coverage and full actual policy acceptance.
- [ ] **MM-02 [EXPLICIT, M6]** Capture expected/actual fees and slippage, trigger versus execution return, configuration/opportunity IDs and adverse post-stop movement at 100ms/500ms/1s/5s. AutoTrader now stores quote-time size/cost context and only emits cost-adjusted extrema when exact fee schedule lineage is validated against entry/exit fills; trigger and execution remain separate. Post-exit tracker records the required 100ms/500ms/1s/5s checkpoints with explicit observed/missed offset coverage; existing actual fill, fee and exit decision provenance remains attached. Costless/incomplete samples do not qualify.
- [ ] **MM-03 [EXPLICIT, H]** Retain chronological executable post-exit paths at 100ms through 60 minutes and remaining strategy horizon. The shared post-exit worker schedules 100ms/500ms/1s/5s checkpoints, then 60s samples through 60 minutes and 120s thereafter; same-symbol marks are reused across due trackers. Live extrema, timestamps, elapsed time and progress update on each quote and survive SQLite tracker restore. The composed test uses two concurrent positions and routes fee-complete paths through AutoTrader durable pages, Learning’s real router and path hydration into durable Learning SQLite with outbox ACK. It verifies costed extrema, shared market/fee reads, independent paths, 60m early ingestion, 120m revision and restart recovery. Controlled schedule and row/byte budgets reach the 30-day bound. Full 30-day sample-volume persistence remains unverified.
- [ ] **MM-04 [DERIVED, H]** Preserve complete-window denominators and distinguish touched barriers from terminal outcomes, winner-to-loser and loser-to-winner by original cohort; retain breakeven/uncertain state.
- [ ] **MM-05 [DERIVED, I]** Enforce source cursor advancement, stable epoch, identity, fee lineage and entry/close bounds; incomplete/restarted paths remain incomplete rather than backfilled. Existing source checks are retained; closed excursion summaries are now joined by exact canonical trade ID and persist both metrics and explicit coverage reasons. Restart marks paths interrupted; no missing historical samples are reconstructed. The cross-component lifecycle verifies actual AutoTrader/PM/Paper data and the Closed Positions projection; full deployed runtime acceptance remains separate.
- [ ] **MM-06 [EXPLICIT, U9]** Drill from excursion aggregates/heatmaps to trade path, entry/exit details and post-exit curves with source and coverage. Closed Positions displays gross/original and extended MFE/MAE; details show path/status/reasons, immutable closed evidence and per-position Learning ingestion state. A bounded fleet coverage aggregate now reconciles unique closed trades and Learning ingestion states; historical backfill recovers only complete immutable replay contexts with authoritative path/cost lineage. Focused Orders & Positions and Excursions model/view tests pass 27/27; TypeScript compilation is clean; Rust API projection tests pass 14/14. Browser/deployed natural-path acceptance and broader Excursions research heatmaps/filters remain open.
- [ ] **MM-07 [EXPLICIT, M6]** Use bounded ring buffers, async batched persistence, configurable TTL/downsampling/storage budgets and visible loss/backpressure monitoring.
- [ ] **MM-08 [EXPLICIT, M6/H]** Capture each position's path from actual entry/fill through its full position lifetime, including multi-day open positions.
- [ ] **MM-09 [EXPLICIT, M6/H]** Sample at one-second cadence for the first 30 minutes of the position lifetime.
- [ ] **MM-10 [EXPLICIT, M6/H]** Sample at sixty-second cadence after the first 30 minutes, continuing through close for multi-day positions.
- [ ] **MM-11 [EXPLICIT, M6/H]** Record extrema and protective/exit barrier observations event-driven throughout the full position lifetime, including between periodic samples where source events establish them.
- [ ] **MM-12 [EXPLICIT, H]** Continue extended post-exit observations at required 100ms, 500ms, 1s and 5s intervals, then through 60 minutes and remaining strategy horizon where source cadence supports them. Production scheduler polls due work at 50ms, retries unavailable immediate marks on a bounded 250ms cadence, and records missing checkpoint offsets. It retains 60s cadence through 60m and 120s afterward. `production_post_exit_worker_delivers_short_then_long_horizon_revisions` verifies concurrent same-symbol tracking, immediate checkpoints, source-costed durable Learning revisions, early short-horizon ingestion, deduplication, boundaries and restart. The controlled 30-day schedule stays under Learning row and byte budgets; full 30-day path-volume persistence remains open under `sbe_ts-c7ag.1.6`.
- [ ] **MM-13 [DERIVED, H]** Deduplicate and share overlapping market paths across concurrent positions without merging their distinct entry, risk, fee or outcome attribution. `run_trade_price_path_sampling` already requests one mark per unique symbol for all active AutoTrader lots; the extended worker now caches one mark per distinct due symbol per scheduler pass and applies the quote to each canonical trade tracker separately. Concurrent overlap regression and storage/performance bounds remain to verify.
- [ ] **MM-14 [EXPLICIT, H]** State replay resolution limits, source cadence gaps, interpolation limits and whether observed extrema/barrier touches are exact or bounded; never imply unavailable tick-level chronology.
- [ ] **MM-15 [DERIVED, M6/I]** Mark lifetime paths incomplete when sampling cadence, event coverage, restart continuity, fee lineage or terminal bounds are missing; no synthetic backfill. Closed API rows show explicit unavailable/pending/collecting/complete/interrupted state and missing reasons; immediate checkpoint misses, source/fee gaps and restart interruption remain fail-closed. Deterministic worker and restart tests pass. The bounded coverage aggregate and idempotent historical projection now classify recovered versus unavailable backfill evidence with provenance. Per-position Learning delivery status and explicit missing-record reasons remain exposed. Completed replay context and outbox share the stable event identity; Learning path hydration, durable revisions, and ACK are verified in the composed lifecycle.
- [ ] **MM-16 [EXPLICIT, M6]** Capture signal and decision context at decision, submission and fill as separate timestamped observations.
- [ ] **MM-17 [EXPLICIT, M6]** Capture realized gross/net return and executable-side basis as distinct lifetime-path measures. Exit audit now includes actual realized net P&L/return separately from size-aware executable-side gross and net path extrema; exact cost schedule coverage is mandatory for net extrema. Deterministic quote-cost and partial-size test passes. Missing fill/fee/FX provenance remains explicit and yields no net excursion.
- [ ] **MM-18 [EXPLICIT, M6/H]** Retain attributable path coverage and completeness denominators by original cohort and position lifetime.

## 12. Chronological What-if and counterfactual analysis

- [ ] **WF-01 [EXPLICIT, H]** Provide research-only What-if for SL, TP, holding, trailing, breakeven and profit protection; never control live decisions from UI research.
- [ ] **WF-02 [EXPLICIT, H]** Replay first valid exit chronologically using costs, liquidity, partial fills and uncertainty; a price touch does not imply passive fill.
- [ ] **WF-03 [EXPLICIT, H]** Compare the same eligible cohort and show original versus alternative P&L, PF, payoff, expectancy/R, holding and capital efficiency.
- [ ] **WF-04 [EXPLICIT, H]** Separate independent trade replay from chronological portfolio replay and capital/risk interaction.
- [ ] **WF-05 [EXPLICIT, H]** Drill parameter heatmaps, individual trade replays and post-exit curves.
- [ ] **WF-06 [DERIVED, I]** Bind each replay to exact source rows, executable side/mark, fee evidence, profile and coverage; report invalid/excluded rows.
- [ ] **WF-07 [EXPLICIT, H]** Reuse Learning validation, effective sample, holdout and promotion safeguards; no automatic promotion from research.
- [ ] **WF-08 [DERIVED, I]** Keep replay asynchronous/bounded and reuse existing simulator/ledger; no duplicate hot-path work or shadow ledger.

## 13. Autonomous capital allocation

- [ ] **CA-01 [EXPLICIT, M5]** Rank competing opportunities by uncertainty-adjusted net expectancy after costs, statistical confidence, effective independent samples, observed outcome days, execution quality and downside risk. Use win rate, average win/loss and profit factor as one coherent return distribution, not independent additive rewards.
- [ ] **CA-02 [EXPLICIT, M5]** Allocate the existing shared eligible pool across strategies/symbols/horizons using evidence-responsive utility and the existing correlation-aware risk controls; no fixed maturity tiers, permanent strategy budgets or independent parallel pool.
- [ ] **CA-03 [EXPLICIT, M5]** Allow small bounded exploratory allocations before full certification; progressively increase or decrease capital from Learning evidence and observed success, retain justified idle cash, and reduce or suspend deteriorating/negative net-edge opportunities while preserving useful scouting.
- [ ] **CA-04 [EXPLICIT, M5]** Reconcile deployable funds, balances, reservations, liquidity and hard risk headroom; atomically reserve and release on fills/cancel/close/restart.
- [ ] **CA-05 [EXPLICIT, M5]** Recycle released capital and rank competing opportunities by marginal expected net portfolio benefit per capital/time with uncertainty, covariance/correlation, execution costs and drawdown; stronger evidence can compound allocation only within operator hard limits.
- [ ] **CA-06 [EXPLICIT, M5]** Avoid switching existing positions unless expected benefit exceeds cost/risk.
- [ ] **CA-07 [EXPLICIT, M5]** Show base/effective budgets, multipliers, utilisation, reservations, deployable idle funds, idle reasons, marginal opportunity value, ranking, eligibility and rejection rationale.
- [ ] **CA-08 [EXPLICIT, M5]** Compare against fixed allocation on total-capital net/risk-adjusted return, drawdown, turnover, time-weighted use and avoidable idle funds; prove utilization did not merely raise exposure.
- [ ] **CA-09 [EXPLICIT, U6]** Allocation UI is read-only, opportunity-specific and does not reintroduce manual strategy/horizon budgets or double-count shared pools.

## 14. Position sizing, volatility, liquidity and supported leverage constraints

- [ ] **PS-01 [EXPLICIT, M5]** Trace sizing defaults, exploratory notional, minimum order/dust, rounding, balances, cap precedence and atomic reservations/releases.
- [ ] **PS-02 [EXPLICIT, M5]** Size/rank continuously by net expectancy, win/loss payoff distribution, profit factor consistency, effective sample size, actual observation-day coverage, statistical uncertainty, evidence freshness, fill/cost quality, drawdown/downside, regime, shared-pool competition and portfolio correlation. Missing days do not erase persisted samples or count as observations; elapsed time alone cannot increase sizing.
- [ ] **PS-03 [DERIVED, I]** Enforce venue collateral, instrument precision, liquidity, supported leverage and portfolio hard limits before reservation and again before execution.
- [ ] **PS-04 [EXPLICIT, M9]** Calculate covariance risk from signed exposure and volatility; monitor gross/net/long/short exposure and concentration.
- [ ] **PS-05 [EXPLICIT, M9]** Use robust correlation estimates and conservative stale/sparse fallbacks; stress correlation/hedge breakdown and account for hedge costs/funding/borrowing.
- [ ] **PS-06 [EXPLICIT, M9]** Distinguish return/exposure correlations from independent evidence; overlapping windows/common events affect effective samples, and Learning confidence/state survives downtime and restart without fabricating missing periods.
- [ ] **PS-07 [EXPLICIT, M9]** Integrate the existing validated cluster/correlation risk in shared-pool ranking and sizing without blanket correlation rejection; preserve full chronological holdout integrity and defer unsupported continuous covariance optimization.
- [ ] **PS-08 [EXPLICIT, U6]** Display binding constraints and unknowns by venue/account without presenting proposed amount as committed capital.

## 15. Portfolio correlation, concentration and exposure risk

- [ ] **CR-01 [EXPLICIT, M9]** Publish consistent versioned correlation/exposure snapshots with freshness and conservative fallback.
- [ ] **CR-02 [EXPLICIT, M9]** Audit rho/hedge calculations, aligned returns, lookbacks, quality and distinct instrument/signal/strategy correlation.
- [ ] **CR-03 [EXPLICIT, M9]** Track signed cluster exposures, concentration, incremental risk and stress behavior.
- [ ] **CR-04 [EXPLICIT, M9]** Evaluate BTC momentum, breadth, relative performance and strategy agreement with matched-horizon benchmarks/ablation.
- [ ] **CR-05 [EXPLICIT, M9]** Evaluate net hedge benefit after costs and venue/account constraints.
- [ ] **CR-06 [EXPLICIT, U5/U6]** Show correlation/risk evidence only from authoritative source, including freshness, grouping, effective samples and decision rationale.

## 16. Financial accounting, fees, P&L and independent reconciliation

- [ ] **FA-01 [EXPLICIT, I]** Reconcile signal→episode→reservation→risk→order/revalidation→partial/full fill→protection/exit→ledger→Learning/UI lifecycle.
- [ ] **FA-02 [EXPLICIT, I]** Reconcile signed quantities, precision, balances, cash, reservations, unsettled amounts, liabilities, fees, conversions and realized/unrealized P&L.
- [ ] **FA-03 [EXPLICIT, I/M2]** Separate estimated from actual costs and maker/taker fees; count fee once, including partial fills and conversion. Partial producer evidence 2026-11-30: Paper Exchange fee-schedule events now carry explicit instrument class and fee-currency convention; simulator declares spot/quote, legacy schedules remain unqualified. Actual matched fills carry fee/currency/schedule identity/evidence; 2 focused tests pass. Full cost attribution/settlement/partial-fill/conversion acceptance remains open under `sbe_ts-gu78.1.10.5` and `sbe_ts-khs0.5.2`. Current Paper Exchange crate passes 51 library + 5 binary tests (`/home/ronnie/.cache/sbe-diagnostics/bounded-6llqi219.log).
- [ ] **FA-04 [EXPLICIT, M3]** Compute performance on consistently defined net-cost basis and reconcile positive/negative/neutral cohorts and denominators.
- [ ] **FA-05 [EXPLICIT, I/U5]** Require independent source/ledger evidence; two projections of the same ledger are not independent reconciliation. Implementation/test evidence 2026-12-01: scripts/local/financial.py reconciles PM interval mark rows against the independent Paper Exchange sampled-mark history using exact symbol, timestamp, bid/ask and source identity. test_open_position_mark_evidence_requires_fresh_identity_and_independent_source, collector paging/identity-gap cases, and the full financial snapshot contract suite pass (42/42). Stale, absent and mismatched mark/FX evidence remains blocked. Current runtime interval completeness and deployment are separate outstanding gates.
- [ ] **FA-06 [EXPLICIT, U5]** Expose evidence epochs/cursors, interval coverage, matched/unmatched rows, mismatch and missing fee/mark/identity/FX reasons. Implementation/test evidence 2026-12-01: the PM operational response now exposes exact per-trade identity plus executable bid/ask and PEx mark epoch/cursor/record ID. `operational_positions_serialize_executable_mark_exposure_and_protection_state` asserts both long/bid and short/ask trade rows with exact IDs and source records; PM suite passes 105/105 with 1 ignored. Independent PEx lookup, interval joins and runtime acceptance remain open.
- [ ] **FA-07 [DERIVED, I]** Make duplicate, out-of-order, cancellation-race and restart recovery idempotent with durable authoritative intent/outcomes.
- [ ] **FA-08 [EXPLICIT, U5]** Withhold profitability/return when valuation interval evidence is incomplete; flat cash, probes and incomplete settlement are not proof. Latest retained reconciliation remains PROVISIONAL/BLOCKED (2026-12-01 08:21 UTC): PM epoch/fill coverage is unavailable, Paper match-evidence page is unavailable, and PM portfolio intervals are incomplete; return fields remain null. Financial contract tests pass 42/42. No runtime data, settings or DB were modified.
- [ ] **FA-09 [DERIVED, U5]** Keep Scout balances, simulated profit and outcomes outside financial portfolio totals.
- [ ] **FA-10 [EXPLICIT, I]** Independently reconcile canonical execution identity across reservation, client/server order, parent order, fill, trade and Paper match IDs; unmatched identity is explicit.
- [ ] **FA-11 [EXPLICIT, I]** Reconcile signed filled quantities, requested/filled/remaining amounts, partials, instrument precision and quantity conservation.
- [ ] **FA-12 [EXPLICIT, I]** Reconcile execution prices, absolute notionals, quote currency and documented currency precision/rounding.
- [ ] **FA-13 [EXPLICIT, I]** Reconcile each fee/cost cashflow by source, amount, sign, currency, maker/taker class and exact-once treatment, including rebates only when authoritative.
- [ ] **FA-14 [EXPLICIT, I]** Reconcile balances, cash, reserved funds, unsettled amounts, liabilities, deposits, withdrawals and transfers independently.
- [ ] **FA-15 [EXPLICIT, I]** Reconcile currency conversion/FX source, timestamp, rate, reporting currency and conversion exactly once.
- [ ] **FA-16 [EXPLICIT, U5/M3]** Reconcile valuation interval identity, timestamps, cadence, coverage, completeness, as-of time and stale/missing marks. Partial implementation evidence 2026-12-01: PM trade rows expose mark source timestamp and PEx identity; the operational response test asserts its exact source record. PM suite passes 105/105 with 1 ignored. This does not yet reconcile interval boundaries/cadence or independently resolve marks against PEx history.
- [ ] **FA-17 [EXPLICIT, M3/I]** Reconcile marked position values and realized/unrealized P&L to executable side, valuation source and interval. Partial implementation evidence 2026-12-01: PM trade-level valuation now carries executable bid/ask, uses bid for long close valuation, and surfaces PEx source identity. `operational_positions_serialize_executable_mark_exposure_and_protection_state` verifies the long-bid and short-ask paths; PM suite passes 105/105 with 1 ignored. Independent PEx-mark contract validation also passes in the 42/42 financial snapshot contract suite. Current natural interval reconciliation and deployment remain outstanding.
- [ ] **FA-18 [EXPLICIT, M3/I]** Reconcile capital attribution and return denominators, including overlapping positions and capital changes.
- [ ] **FA-19 [EXPLICIT, I]** Reconcile reservation creation, partial consumption, release, cancellation, close and restart without duplicate or leaked capital.
- [ ] **FA-20 [EXPLICIT, I]** Reconcile source epochs, cursors, interval boundaries, duplicate/out-of-order rows and deterministic equal-time ordering.
- [ ] **FA-21 [EXPLICIT, I/U5]** Report matched, unmatched, mismatch, quarantined and incomplete row counts with source populations and exclusion reasons.
- [ ] **FA-22 [EXPLICIT, M3/U5]** Withhold aggregate profitability and risk-adjusted reports when required execution, fee, FX, valuation interval or capital attribution evidence is incomplete.
- [ ] **FA-23 [DERIVED, M3/I]** Keep realized and unrealized P&L attribution lifecycle-consistent: fully closed same-symbol trades must not change the cost basis of a different still-open lifecycle. Reconcile open-lifecycle P&L with account totals and preserve symbol-level exposure aggregation; define a conservative fallback for legacy or unattributed fills. Regression coverage must include a same-symbol open lot plus a separate round-trip lifecycle and assert realized/unrealized and equity reconciliation.

## 17. Performance analytics and risk-adjusted metrics

- [ ] **PA-01 [EXPLICIT, M3]** Report net expectancy, PF, average net win/loss, break-even win rate, costs, gross/net outcome rates and valid denominators.
- [ ] **PA-02 [EXPLICIT, M3]** Calculate Sharpe, Sortino, Calmar, maximum drawdown, annualized volatility/downside deviation and rolling 7/30/90-day windows.
- [ ] **PA-03 [EXPLICIT, M3]** Group by portfolio, exchange, strategy, symbol, strategy-symbol, profile, direction, horizon and strict/exploratory cohort; never mix Scout and AutoTrader.
- [ ] **PA-04 [EXPLICIT, M3]** Attach sample count, observation duration, interval coverage, cost basis, capital attribution, risk-free rate, annualization convention, suitability and supported uncertainty method.
- [ ] **PA-05 [EXPLICIT, M3]** Calculate only from authoritative consistent net valuation intervals with explicit deposits/withdrawals/transfers/overlap/capital treatment.
- [ ] **PA-06 [EXPLICIT, M3]** Withhold incomplete windows and undefined/zero-variance/short/sparse/irregular metrics with reason; never synthesize zero or infinity.
- [ ] **PA-07 [EXPLICIT, M3]** Use documented calendar-time convention, actually valued inactive intervals, disclosed cadence/risk-free conversion and serial-correlation-aware uncertainty.
- [ ] **PA-08 [EXPLICIT, M3]** Define drawdown from attributed net wealth and Calmar as annualized compound return divided by positive maximum drawdown.
- [ ] **PA-09 [EXPLICIT, M3]** Expose sortable/filterable comparable history in Strategy Performance, Portfolio, Capital Allocation, Learning, What-if and exit-candidate comparisons.
- [ ] **PA-10 [EXPLICIT, M3]** Do not optimize Sharpe alone or invent promotion thresholds; consider expectancy, uncertainty, costs, liquidity, drawdown, correlation and OOS stability.
- [ ] **PA-11 [EXPLICIT, M3]** Deterministically test formulas, gaps, irregular sampling, annualization, zero volatility, capital attribution and withholding; UI tests cover provenance/grouping/filter/sort.

## 18. Active evidence-gap detection, scheduling, acquisition and recovery

- [ ] **EG-01 [EXPLICIT, M13]** Maintain decision-specific gaps and effective sample/window/freshness needs; do not impose universal sample targets.
- [ ] **EG-02 [EXPLICIT, M13]** Rank gaps by information value, blocked decision, uncertainty, freshness and capacity; reserve under-sampled coverage.
- [ ] **EG-03 [EXPLICIT, M13]** Schedule supported backfill, Scout, walk-forward and forecast/signal evidence with deduplication, bounded retry/concurrency and market availability.
- [ ] **EG-04 [EXPLICIT, M13]** Expose queued, collecting, waiting-for-market, capacity-blocked, stale/stalled, failed, excluded, completed, accepted and resolved as distinct non-linear states.
- [ ] **EG-05 [EXPLICIT, M13]** Detect missing ranges, worker heartbeat/decision, last/next evaluation, progress, stalled work and recovery action.
- [ ] **EG-06 [EXPLICIT, M13]** Accepted evidence closes/reduces gaps and triggers decision reassessment; negative evidence can satisfy an acquisition need.
- [ ] **EG-07 [DERIVED, I]** Restart recovers job/gap state without duplicate assignments or false completion.
- [ ] **EG-08 [EXPLICIT, U8]** UI presents gap reason, root cause, priority, blocked decision, ranges, samples/windows, confidence, freshness, activity, accepted gain and blocker/action.

## 19. Persistence, restart recovery, idempotency and deduplication

- [ ] **PR-01 [EXPLICIT, I]** Persist canonical identities, profile/config versions, timestamps, source/mode and lifecycle state compatibly.
- [ ] **PR-02 [EXPLICIT, I]** Recover acknowledged durable records after service/worker restart and reconcile bounded pages without losing authoritative evidence.
- [ ] **PR-03 [EXPLICIT, I]** Test duplicate/out-of-order events, 4,096-entry cache overflow, persistence failure and RSocket disconnect.
- [ ] **PR-04 [DERIVED, I]** Deduplicate opportunity, order/fill, Learning event, acquisition job and source cursor by stable identity across retries/restarts.
- [ ] **PR-05 [EXPLICIT, M13]** Recover evidence gaps, acquisition jobs, profile state and expiry accurately; do not mark lost/stale work completed.
- [ ] **PR-06 [DERIVED, I]** Preserve historical records and fail closed for ambiguous lineage rather than backfilling/inferencing.
- [ ] **PR-07 [EXPLICIT, U]** UI models cancel subscriptions/requests and clean up instance-owned lifecycle on removal or scope changes.

## 20. System latency, throughput and workload isolation

- [ ] **LT-01 [EXPLICIT, I]** Measure ingress-to-validated/risk-approved/reserved-submit-ready latency including queue wait and feature evaluation; separate raw market and precomputed signal paths.
- [ ] **LT-02 [EXPLICIT, I]** Report p50/p95/p99/p99.9, throughput, queue age, contention, CPU/memory and dropped telemetry, including rejected decisions.
- [ ] **LT-03 [EXPLICIT, I]** Measure emergency stop trigger-to-output and separate exchange transmission, acknowledgement and fill timing.
- [ ] **LT-04 [EXPLICIT, I]** For V35.5, test sustained >=30 signals/sec on the representative ordinary workload plus simultaneous cross-symbol bursts/reservations and the mandatory 5,000-Scout soak; the prior >=100/s target is a non-blocking future capacity aspiration.
- [ ] **LT-05 [EXPLICIT, I]** Apply the explicitly user-authorized V35.5 ordinary limits: event p50<=25ms, p95<=40ms, p99<=50ms and sustained throughput>=30 signals/s. Emergency IOC p99<=2ms remains unchanged and mandatory; former ordinary 2/5/10ms and 100/s limits remain traceable as future optimization only.
- [ ] **LT-06 [EXPLICIT, I]** Bound queues, memory, retries, storage and background resources; telemetry/analytics/UI cannot block trading.
- [ ] **LT-07 [EXPLICIT, I]** Give emergency protective exits priority; stale state/saturation/persistence failure suspends affected entries while preserving exits/reconciliation.
- [ ] **LT-08 [EXPLICIT, I]** Load/soak tests cover DB/RSocket failures, snapshot concurrency, UI subscriptions, emergency stops, safe recovery and no authoritative event loss.
- [ ] **LT-09 [DERIVED, I]** Record hardware/build/workload/sample count/revision/dirty state and compare identical workloads; a component mock benchmark cannot pass end-to-end acceptance.

## 21. Controls & Safety widget

- [ ] **UI1-01 [EXPLICIT, U1/Q]** Compactly show enabled state distinct from Paper/Live mode, market-data exchange versus execution venue/account, audit, safety latch, emergency stop and config version/freshness/change.
- [ ] **UI1-02 [EXPLICIT, U1]** Show supported global/venue controls and authorized apply/confirm/disable/emergency actions; preserve safety semantics.
- [ ] **UI1-03 [EXPLICIT, U1]** Compact two-column settings show capital, order size, daily notional/loss, position count, exploration allowance, stop/target and allowed scope; advanced details expand.
- [ ] **UI1-04 [EXPLICIT, U1]** Remove editable strategy/horizon budget maps and stale zero transmissions; link computed allocation without requiring allocation widget mounted.
- [ ] **UI1-05 [DERIVED, U1]** Unknown/stale settings are explicit; Paper never appears as LIVE and infrastructure detail stays in Grafana.
- [ ] **UI1-06 [EXPLICIT, U1]** Display enabled/disabled automation state independently from execution mode.
- [ ] **UI1-07 [EXPLICIT, U1]** Display Paper/Live mode and make Paper impossible to mislabel as LIVE.
- [ ] **UI1-08 [EXPLICIT, U1]** Display market-data exchange independently from execution venue and account.
- [ ] **UI1-09 [EXPLICIT, U1]** Display audit state, safety latch and emergency-stop state independently.
- [ ] **UI1-10 [EXPLICIT, U1]** Display effective configuration version, freshness and last change.
- [ ] **UI1-11 [EXPLICIT, U1]** Expose only supported global and venue controls with authorized apply/confirm/disable/emergency interactions.
- [ ] **UI1-12 [EXPLICIT, U1]** Show capital and order-size settings.
- [ ] **UI1-13 [EXPLICIT, U1]** Show daily notional/loss and position-count limits.
- [ ] **UI1-14 [EXPLICIT, U1]** Show exploration allowance and configured stop/target limits with scope.
- [ ] **UI1-15 [EXPLICIT, U1]** Keep advanced settings in expandable detail.
- [ ] **UI1-16 [EXPLICIT, U1]** Remove editable per-strategy and per-horizon budget maps.
- [ ] **UI1-17 [EXPLICIT, U1]** Do not transmit stale or zero legacy budget-map values.
- [ ] **UI1-18 [DERIVED, U1]** Provide concise unavailable/unknown/stale explanations without presenting missing settings as zero.

## 22. Decision Funnel widget

- [ ] **UI2-01 [EXPLICIT, U2/Q]** Separate AutoTrader and Scout modes; summary funnel, breakdown table and selectable heatmap.
- [ ] **UI2-02 [EXPLICIT, U2]** Show cycle ID/time/age/freshness/outcome/blocker and latest/1h/24h/7d/30d/custom retention filters. The AutoTrader Model retains the last authoritative report during transport failures, marks the status source stale/unavailable, and recovers on the next poll without page reload; deterministic outage/recovery test passes 1/1 within the 15-test AutoTraderModel/RSocket suite. Runtime outage recovery and all retention-filter clauses remain separate.
- [ ] **UI2-03 [EXPLICIT, U2]** AutoTrader stages cover market events, worker evaluations, received signals, allowed/fresh/directional opportunities, strategy/evidence checks, strict/exploratory, portfolio/risk, selection, execution eligibility, attempts/submission/ack, fills, opened/closed/reconciled trades and Learning acceptance.
- [ ] **UI2-04 [EXPLICIT, U2]** Scout stages cover signal, eligibility, assignment, opening, completion, evaluation, acceptance/exclusion and effective gain without mixing counts.
- [ ] **UI2-05 [EXPLICIT, U2]** Group/filter by exchange, symbol, strategy, symbol+strategy, profile/version, direction, horizon and policy; heatmap supports required stage/blocker/activity metrics.
- [ ] **UI2-06 [EXPLICIT, U2]** Candidate drilldown includes identities/profile/direction/mode, decision-time price/bid/ask/source/book age, stage/gate/observed/comparator/required value, reasons and linked worker/order/fill.
- [ ] **UI2-07 [DERIVED, U2]** Show original exploratory reservation/source episode and release/dedup status where supported; rejected/post-selection failures are not labeled “no signal.”
- [ ] **UI2-08 [DERIVED, U2]** Funnel/table/heatmap aggregate clicks preserve filters and drill into matching records/details with back navigation.
- [ ] **UI2-09 [EXPLICIT, U2]** Provide independent AutoTrader and Scout population selectors.
- [ ] **UI2-10 [EXPLICIT, U2]** Provide summary funnel, breakdown table and selectable heatmap views.
- [ ] **UI2-11 [EXPLICIT, U2]** Show cycle identity, timestamp, age, freshness, outcome and primary blocker.
- [ ] **UI2-12 [EXPLICIT, U2]** Provide latest, 1h, 24h, 7d, 30d and custom time-range filters.
- [ ] **UI2-13 [EXPLICIT, U2]** Show AutoTrader market-event and worker-evaluation denominators separately.
- [ ] **UI2-14 [EXPLICIT, U2]** Show received, allowed, fresh, directional and opportunity populations.
- [ ] **UI2-15 [EXPLICIT, U2]** Show strategy/evidence, strict/exploratory, portfolio/risk and selection stages.
- [ ] **UI2-16 [EXPLICIT, U2]** Show execution eligibility, attempts, submissions, acknowledgements, fills, opened/closed/reconciled trades and Learning acceptance.
- [ ] **UI2-17 [EXPLICIT, U2]** Show Scout signal, eligibility, assignment, opening, completion, evaluation, acceptance, exclusion and effective-gain stages.
- [ ] **UI2-18 [EXPLICIT, U2]** Filter/group by exchange, symbol, strategy, symbol+strategy, profile/version, direction, horizon and policy. AutoTrader latest candidate details now filter exact source profile ID and source-reported strict/exploratory/unknown policy; symbol/strategy filtering and pair grouping remain. Tests verify model behavior and source-specific missing-dimension caveats for AutoTrader, persisted Insights and Scout (model/view integration 66/66). Exchange, profile version, direction and horizon are missing in AutoTrader candidate DTO; persisted/Scout contracts also lack profile/policy. Those dimensions remain visibly unavailable, so the item stays partial.
- [ ] **UI2-19 [EXPLICIT, U2]** Select heatmap metric for stage, blocker and activity dimensions.
- [ ] **UI2-20 [EXPLICIT, U2]** Drill into decision identities, profile, direction, mode and decision-time market source/price/bid/ask/book age.
- [ ] **UI2-21 [EXPLICIT, U2]** Drill into gate, observed value, comparator, required value, reason and linked worker/order/fill.
- [ ] **UI2-22 [DERIVED, U2]** Preserve exploratory reservation/source episode and release/dedup status where supported.
- [ ] **UI2-23 [DERIVED, U2]** Do not label post-selection failure or rejected candidates as “no signal.”
- [ ] **UI2-24 [EXPLICIT, U2]** Disclose denominator reconciliation and non-monotonic producer populations. AutoTrader cycle, persisted Insights and Scout views now explain that source populations do not share a reconciled denominator and may be non-monotonic; Scout remains partitioned by worker and population. The all-source render regression passes 1/1. No cross-source denominator is invented; runtime/operator acceptance remains open.
- [ ] **UI2-25 [EXPLICIT, U2]** Distinguish unavailable, truncated, zero, missing and stale populations. Existing AutoTrader, persisted Insights and Scout views preserve their distinct source states; a new all-source view regression passes 1/1 for stale, truncated, measured zero, missing and unavailable. No rendering defect or count substitution was found; operator/browser acceptance remains open.
- [ ] **UI2-26 [EXPLICIT, U2]** Filter the funnel by exchange.
- [ ] **UI2-27 [EXPLICIT, U2]** Filter the funnel by symbol.
- [ ] **UI2-28 [EXPLICIT, U2]** Filter the funnel by strategy and symbol+strategy.
- [ ] **UI2-29 [EXPLICIT, U2]** Filter the funnel by profile/version.
- [ ] **UI2-30 [EXPLICIT, U2]** Filter the funnel by direction.
- [ ] **UI2-31 [EXPLICIT, U2]** Filter the funnel by horizon.
- [ ] **UI2-32 [EXPLICIT, U2]** Filter the funnel by strict/exploratory policy.
- [ ] **UI2-33 [EXPLICIT, U2]** Drill down from a stage count to the matching records.
- [ ] **UI2-34 [EXPLICIT, U2]** Drill down from a blocker count to the matching records.
- [x] **UI2-35 [EXPLICIT, U2]** Drill down from a heatmap cell to its exact population. Complete in the existing Decision Funnel: exact symbol/strategy cell selection preserves other filters and routes to Funnel; unknown-key/no-population cells are disabled. `AutoTraderDiagnostics.test.ts` model/view suite passes 69/69; React project typecheck, Prettier and `just diff-check` pass. Beads `sbe_ts-q8or.11.11.7`. Runtime and operator acceptance remain separately open.
- [x] **UI2-36 [EXPLICIT, U2]** Preserve source/range, dimension, eligibility filters, cycle and selected stage across Funnel/Heatmap navigation. `preserves all selected AutoTrader Funnel state through heatmap-to-funnel round trips` passes for non-default 24h, pair, exploratory, symbol, strategy, profile, policy, cycle and stage state. Model/view suites 70/70; app typecheck, Prettier and `just diff-check` pass. Scout mode forces Funnel because heatmap is AutoTrader-only. Beads `sbe_ts-q8or.11.11.8`; runtime/operator gates remain open.
- [ ] **UI2-37 [EXPLICIT, U2]** Render canonical stage progression, conversion rates and dominant blockers as compact funnel visualization.
- [ ] **UI2-38 [EXPLICIT, U2]** Keep underlying individual rejection records accessible after grouped blocker summaries.
- [ ] **UI2-39 [EXPLICIT, U2]** Group funnels by whole portfolio.
- [ ] **UI2-40 [EXPLICIT, U2]** Group funnels by symbol, strategy and symbol/strategy pair.
- [ ] **UI2-41 [EXPLICIT, U2]** Group funnels by profile, direction and horizon.
- [ ] **UI2-42 [EXPLICIT, U2]** Group funnels by regime, strict/exploratory eligibility and actual selection mode where available.
- [ ] **UI2-43 [EXPLICIT, U2]** Include configured but inactive strategies and monitored symbols, including zero-activity combinations.
- [ ] **UI2-44 [EXPLICIT, U2]** Distinguish configured-inactive, no qualifying signal, rejected, evidence-blocked and execution-blocked states.
- [ ] **UI2-45 [EXPLICIT, U2]** Distinguish missing diagnostics, stale data and unsupported symbol/strategy combinations.
- [ ] **UI2-46 [EXPLICIT, U2]** Show stage absolute counts and conversion percentages.
- [ ] **UI2-47 [EXPLICIT, U2]** Show rejection counts, dominant reasons, latest activity, freshness, coverage, pending outcomes and truncation.
- [ ] **UI2-48 [EXPLICIT, U2]** Permit sorting by applicable funnel matrix metrics.
- [ ] **UI2-49 [EXPLICIT, U2]** Heatmap-select signal count, eligible count, strict/exploratory rate, selection/submission/fill rate, dominant rejection stage and time since activity.
- [ ] **UI2-50 [EXPLICIT, U2]** Show only authoritative rejection gates and distinguish primary rejection from additional failed gates.
- [ ] **UI2-51 [EXPLICIT, U2]** Do not count one rejected candidate multiple times unless explicitly reporting gate occurrences.
- [ ] **UI2-52 [EXPLICIT, U2]** Drill decision/event/episode/cycle identity, symbol, strategy, profile/version, direction and horizon.
- [ ] **UI2-53 [EXPLICIT, U2]** Drill strict eligibility, exploratory eligibility and actual selection mode separately.
- [ ] **UI2-54 [EXPLICIT, U2]** Drill decision-time price, executable bid/ask, source and freshness.
- [ ] **UI2-55 [EXPLICIT, U2]** Drill gate, observed value, required value, comparator, pass/fail and primary/additional reason.
- [ ] **UI2-56 [EXPLICIT, U2]** Drill selection/ranking and associated order/fill/trade identities.
- [ ] **UI2-57 [EXPLICIT, U2]** Link each candidate to originating worker evaluation and downstream lifecycle.
- [ ] **UI2-58 [EXPLICIT, U2]** Visualize signal, direction, conversion, rejection, eligibility, submission and fill trends over time.
- [ ] **UI2-59 [EXPLICIT, U2]** Visualize persistent symbol/strategy starvation and symbol/strategy conversion comparisons.
- [ ] **UI2-60 [EXPLICIT, U2]** Limit selectable history to retained evidence and disclose actual range coverage.
- [ ] **UI2-61 [EXPLICIT, U2]** Preserve distinct identities and deduplication for unique events, repeated evaluations, unique episodes, retries, acknowledgements and partial fills.
- [ ] **UI2-62 [EXPLICIT, U2]** Distinguish pending outcomes from terminal failures.

## 23. Orders & Positions widget

- [ ] **UI3-01 [EXPLICIT, U3/Q/H]** Separate AutoTrader Open/Orders/Closed/Protection from simulated Scout Open/Completed; show shared instrument/order filters, venue/account and as-of time.
- [ ] **UI3-02 [EXPLICIT, U3]** Summary shows open positions, pending orders, exposure, net unrealized P&L and protection status.
- [ ] **UI3-03 [EXPLICIT, U3/H]** Open rows embed Net vs Breakeven executable-close bar, net breakeven, SL/TP/profit-protection markers, net close-now P&L and distances for long/short.
- [ ] **UI3-04 [EXPLICIT, U3]** Use paid entry and supported estimated exit fees, executable bid/ask, consistent net basis and clear missing/stale/trigger-versus-execution state.
- [ ] **UI3-05 [EXPLICIT, U3]** Configurable columns include symbol, strategy/profile, direction, policy, venue, quantity/notional, prices, holding/max hold, gross/net P&L, fees, forecast/exit and freshness.
- [ ] **UI3-06 [EXPLICIT, U3]** Expand lineage/protection details; orders preserve IDs, parent link, type, requested/filled/remaining, prices, maker/taker, state/timestamps/ack/cancel/reject/expiry/recovery.
- [ ] **UI3-07 [EXPLICIT, U3]** Protection shows type/trigger/quantity/lifecycle/recovery/audit and flags missing/invalid protection.
- [ ] **UI3-08 [EXPLICIT, U3]** Closed rows show close time, realized gross/net, fees, hold, supported exit reason, reconciliation/Learning status and path-qualified MFE/MAE/capture. Closed ledger rows join persisted summaries by canonical `tradeId`; the table now shows original MFE/MAE beside live cost-qualified Extended MFE/MAE and observation progress/status. The expanded row maps the bounded entry-through-exit path and labels entry, exit, original and extended extrema plus missed-profit/avoided-loss deltas. AutoTrader activity snapshots refresh every 5s and the shared React model refreshes from its existing stream/10s timer; no per-position subscription was added. Targeted table/model tests and TypeScript compilation pass. Reconciliation/Learning status and deployed UI confirmation remain partial.
- [ ] **UI3-09 [DERIVED, H]** Empty positions render one concise state; stale/missing marks remain visible; expanded details wrap without overlap/horizontal overflow.
- [ ] **UI3-10 [DERIVED, U3]** Open-position bars update without full table refresh; multiple widget instances keep independent filters/layout/state.
- [ ] **UI3-11 [EXPLICIT, U3]** Provide AutoTrader Open, Orders, Closed and Protection tabs.
- [ ] **UI3-12 [EXPLICIT, U3]** Provide separate simulated Scout Open and Completed modes.
- [ ] **UI3-13 [EXPLICIT, U3]** Provide shared instrument/order filters and separate venue/account and as-of context.
- [ ] **UI3-14 [EXPLICIT, U3]** Show open-position, pending-order, exposure, net-unrealized-P&L and protection summary metrics.
- [ ] **UI3-15 [EXPLICIT, U3]** Render executable-close Net-vs-Breakeven bars with long/short correct direction.
- [ ] **UI3-16 [EXPLICIT, U3]** Render net breakeven and stop-loss, take-profit, profit-protection markers.
- [ ] **UI3-17 [EXPLICIT, U3]** Render net close-now P&L and distance to each applicable barrier.
- [ ] **UI3-18 [EXPLICIT, U3]** Use paid entry costs, supported estimated exit fees and executable bid/ask for net close calculations.
- [ ] **UI3-19 [EXPLICIT, U3]** Distinguish missing/stale marks and trigger price from executable outcome.
- [ ] **UI3-20 [EXPLICIT, U3]** Allow configurable position/order columns for identity, policy, venue, quantities, prices, holding, P&L, fees, forecasts/exits and freshness.
- [ ] **UI3-21 [EXPLICIT, U3]** Expand lineage and protection details without placing raw diagnostics in the primary table.
- [ ] **UI3-22 [EXPLICIT, U3]** Preserve order IDs, parent linkage, type, requested/filled/remaining amounts, prices and maker/taker state.
- [ ] **UI3-23 [EXPLICIT, U3]** Preserve order lifecycle timestamps, acknowledgement, cancel/reject/expiry and recovery details.
- [ ] **UI3-24 [EXPLICIT, U3]** Show protection type, trigger, quantity, lifecycle, recovery and audit; flag missing/invalid protection.
- [ ] **UI3-25 [EXPLICIT, U3]** Show closed gross/net realized P&L, fees, holding, supported exit reason, reconciliation/Learning status and qualified excursion metrics. Backend now projects the exact persisted lifetime excursion summary onto each closed ledger row; the existing table shows gross MFE/MAE and extended observation state while preserving null net values when costs are incomplete. React tests pass 26/26; deployment/UI verification remains pending.
- [ ] **UI3-26 [EXPLICIT, U3]** Filter positions/orders by instrument.
- [ ] **UI3-27 [EXPLICIT, U3]** Filter positions/orders by order state and lifecycle.
- [ ] **UI3-28 [EXPLICIT, U3]** Filter positions/orders by venue/account while retaining market-data exchange as a separate dimension.
- [ ] **UI3-29 [EXPLICIT, U3]** Configure symbol, strategy/profile, direction and policy columns independently.
- [ ] **UI3-30 [EXPLICIT, U3]** Configure venue, quantity/notional, entry/mark/exit price columns independently.
- [ ] **UI3-31 [EXPLICIT, U3]** Configure holding/max-hold, gross/net P&L, fees and forecast/exit columns independently.
- [ ] **UI3-32 [EXPLICIT, U3]** Configure freshness and lifecycle status columns independently.
- [ ] **UI3-33 [EXPLICIT, U3]** Drill position summary metrics to matching open-position records.
- [ ] **UI3-34 [EXPLICIT, U3]** Drill order summary metrics to matching order records.
- [ ] **UI3-35 [EXPLICIT, U3]** Expand a row to lineage, protection, fill and recovery details.
- [ ] **UI3-36 [EXPLICIT, U3]** Show requested, filled and remaining quantities as distinct order values.
- [ ] **UI3-37 [EXPLICIT, U3]** Show order acknowledgements, cancellations, rejections and expiries as distinct lifecycle events.
- [ ] **UI3-38 [EXPLICIT, U3]** Show protection state transitions and missing/invalid protection warnings.
- [ ] **UI3-39 [EXPLICIT, U3]** Show open/closed state and AutoTrader/Scout mode without combining their financial populations.
- [ ] **UI3-40 [EXPLICIT, U3]** Update executable-close bars from current authoritative marks without refreshing the full table.
- [ ] **UI3-41 [EXPLICIT, U3]** Show entry price and current executable price independently.
- [ ] **UI3-42 [EXPLICIT, U3]** Show gross and net unrealized P&L independently.
- [ ] **UI3-43 [EXPLICIT, U3]** Show paid fees and estimated exit fees independently.
- [ ] **UI3-44 [EXPLICIT, U3]** Show holding duration and maximum permitted holding duration independently.
- [ ] **UI3-45 [EXPLICIT, U3]** Show selected exit policy/profile version and parameter source.
- [ ] **UI3-46 [EXPLICIT, U3]** Show original stop/target and immutable initial monetary risk denominator.
- [ ] **UI3-47 [EXPLICIT, U3]** Show subsequent protection adjustments with authorization/reason and trigger/execution prices.
- [ ] **UI3-48 [EXPLICIT, U3]** Show profit-protection state and protective order/barrier status.
- [ ] **UI3-49 [EXPLICIT, U3]** Show forecast-driven exit or deferral state.
- [ ] **UI3-50 [EXPLICIT, U3]** Visualize position exposure by symbol and strategy.
- [ ] **UI3-51 [EXPLICIT, U3]** Visualize open-position holding duration, position-level net P&L and exit-reason distribution.
- [ ] **UI3-52 [EXPLICIT, U3]** Link each position to decision, execution, reconciliation, performance and Learning outcome.
- [ ] **UI3-53 [EXPLICIT, U3]** Report realized R only when initial risk, executable path and fee evidence are complete and reconciled.

## 24. Execution Quality widget

- [ ] **UI4-01 [EXPLICIT, U4]** Separate actual AutoTrader execution from Scout simulation; Overview/Orders/History with sortable breakdowns by venue/instrument/strategy/direction/horizon/type/policy.
- [ ] **UI4-02 [EXPLICIT, U4]** Show eligible/attempted/submitted/acknowledged, full/partial/no-fill, reject/cancel/expiry, fill times, maker/taker, fees, slippage and cost coverage.
- [ ] **UI4-03 [EXPLICIT, U4]** Distinguish overlapping lifecycle counts from mutually exclusive terminal outcomes.
- [ ] **UI4-04 [EXPLICIT, U4]** Aggregate drills to filtered orders; inline detail/pricing bar shows limit, relevant bid/ask/time/distance, age/lifetime, fills, market touch, cancellation/revalidation and completeness.
- [ ] **UI4-05 [EXPLICIT, U4]** Preserve evidence to diagnose pricing/staleness/matcher/cancellation/revalidation/lifecycle; no dedicated per-order lifetime chart.
- [ ] **UI4-06 [EXPLICIT, U4]** Opportunity cost defines counterfactual/reference/window/horizon/cohort/sample/cost; observed movement is not causal saved/lost profit without attribution.
- [ ] **UI4-07 [EXPLICIT, U4]** Scout simulation shows path/cost assumptions/completed/excluded/coverage; never imply actual fills.
- [ ] **UI4-08 [EXPLICIT, U4]** Provide Overview, Orders and History tabs.
- [ ] **UI4-09 [EXPLICIT, U4]** Group/sort by venue, instrument, strategy, direction, horizon, order type and policy.
- [ ] **UI4-10 [EXPLICIT, U4]** Report eligible, attempted, submitted and acknowledged counts separately.
- [ ] **UI4-11 [EXPLICIT, U4]** Report full/partial/no-fill, reject/cancel/expiry terminal outcomes separately.
- [ ] **UI4-12 [EXPLICIT, U4]** Report time-to-first-fill and time-to-completion.
- [ ] **UI4-13 [EXPLICIT, U4]** Report maker/taker fees, slippage and cost coverage.
- [ ] **UI4-14 [EXPLICIT, U4]** Distinguish overlapping lifecycle counts from mutually exclusive terminal outcomes.
- [ ] **UI4-15 [EXPLICIT, U4]** Drill aggregates to the exact filtered order population and expandable individual order details.
- [ ] **UI4-16 [EXPLICIT, U4]** Show limit price, relevant bid/ask, timestamp and price distance in the individual order visualisation.
- [ ] **UI4-17 [EXPLICIT, U4]** Show age/lifetime, fills, market touch, cancellation and revalidation completeness in order detail.
- [ ] **UI4-18 [EXPLICIT, U4]** Define counterfactual reference, window, horizon, cohort, sample and costs for opportunity-cost display.
- [ ] **UI4-19 [EXPLICIT, U4]** Keep observed price movement distinct from attributed saved/lost profit.
- [ ] **UI4-20 [EXPLICIT, U4]** Display Scout path/cost assumptions, completed/excluded counts and coverage as simulation.
- [ ] **UI4-21 [EXPLICIT, U4]** Filter execution records by venue.
- [ ] **UI4-22 [EXPLICIT, U4]** Filter execution records by instrument, strategy and direction.
- [ ] **UI4-23 [EXPLICIT, U4]** Filter execution records by horizon, order type and execution policy.
- [ ] **UI4-24 [EXPLICIT, U4]** Drill each lifecycle metric to matching order records.
- [ ] **UI4-25 [EXPLICIT, U4]** Drill price-distance visualization to the individual order and its relevant market quote.
- [ ] **UI4-26 [EXPLICIT, U4]** Distinguish order market touch from confirmed fill.
- [ ] **UI4-27 [EXPLICIT, U4]** Keep raw order lifecycle records out of the primary view while retaining detail access.
- [ ] **UI4-28 [EXPLICIT, U4]** Display actual AutoTrader execution and Scout simulation in separate modes.
- [ ] **UI4-29 [EXPLICIT, U4]** Show eligible opportunity and attempted-order counts.
- [ ] **UI4-30 [EXPLICIT, U4]** Show submitted and acknowledged order counts.
- [ ] **UI4-31 [EXPLICIT, U4]** Show full-fill, partial-fill and unfilled rates with denominators.
- [ ] **UI4-32 [EXPLICIT, U4]** Show rejection, cancellation and expiry rates with terminal denominators.
- [ ] **UI4-33 [EXPLICIT, U4]** Show time-to-first-fill and time-to-completion distributions.
- [ ] **UI4-34 [EXPLICIT, U4]** Show maker/taker distribution and execution fees.
- [ ] **UI4-35 [EXPLICIT, U4]** Show slippage and evidence coverage.
- [ ] **UI4-36 [EXPLICIT, U4]** Visualize fill rates by symbol/strategy, cancellation/expiry trends and time-to-fill distributions.
- [ ] **UI4-37 [EXPLICIT, U4]** Visualize maker/taker proportions, fees/slippage over time, conversion trends and passive effectiveness.
- [ ] **UI4-38 [EXPLICIT, U4]** Distinguish pricing defects, stale/missing market data, matcher defects, premature cancellation, incorrect revalidation and lifecycle inconsistency.
- [ ] **UI4-39 [EXPLICIT, U4]** Provide available matching evidence for whether a passive order price was reached.
- [ ] **UI4-40 [EXPLICIT, U4]** Define executable reference price, observation window, evaluation horizon, population, sample, costs and completeness for counterfactual returns.

## 25. Portfolio & Reconciliation widget

- [ ] **UI5-01 [EXPLICIT, U5]** Financial accounts only; compact equity/cash/currency/P&L/fees/trading capital/available-reserved-deployed/utilization/return/drawdown summary.
- [ ] **UI5-02 [EXPLICIT, U5]** Show marked position value, valuation/FX timestamps and reporting currency only where supported.
- [ ] **UI5-03 [EXPLICIT, U5]** Overview/Balances/Reconciliation include consolidated/per-account balances, history, deposits/withdrawals/capital adjustments and gross win/loss plus fee attribution.
- [ ] **UI5-04 [EXPLICIT, U5]** Compact reconciliation status expands source records, epochs/cursors, interval/history coverage, match/unmatch/mismatch and missing-data reasons.
- [ ] **UI5-05 [EXPLICIT, U5]** Distinguish complete/provisional/not-evaluated/incomplete/stale/unavailable; flat cash/probe/same-ledger projections do not prove settlement/profit/independence.
- [ ] **UI5-06 [EXPLICIT, U5]** Totals drill to transactions; Scout excluded and detailed strategy profitability belongs in Strategy Performance.
- [ ] **UI5-07 [EXPLICIT, U5]** Show equity and cash by currency/account.
- [ ] **UI5-08 [EXPLICIT, U5]** Show gross gains, gross losses, fees and net realized P&L as distinct values.
- [ ] **UI5-09 [EXPLICIT, U5]** Show trading capital, available/reserved/deployed capital, utilization, return and drawdown.
- [ ] **UI5-10 [EXPLICIT, U5]** Show marked position value only with valuation source/time and supported reporting currency.
- [ ] **UI5-11 [EXPLICIT, U5]** Provide Overview, Balances and Reconciliation tabs.
- [ ] **UI5-12 [EXPLICIT, U5]** Show consolidated and per-account balances.
- [ ] **UI5-13 [EXPLICIT, U5]** Show selectable historical portfolio/capital/P&L charts.
- [ ] **UI5-14 [EXPLICIT, U5]** Show deposits, withdrawals, transfers and capital adjustments.
- [ ] **UI5-15 [EXPLICIT, U5]** Show gross win/loss and fee attribution by source.
- [ ] **UI5-16 [EXPLICIT, U5]** Expand reconciliation status to source records, epoch/cursor and interval/history coverage.
- [ ] **UI5-17 [EXPLICIT, U5]** Show matched, unmatched, mismatch and missing-data reasons.
- [ ] **UI5-18 [EXPLICIT, U5]** Distinguish complete, provisional, not-evaluated, incomplete, stale and unavailable states.
- [ ] **UI5-19 [EXPLICIT, U5]** Do not treat flat cash, probes or same-ledger projections as proof of settlement, profitability or independent reconciliation.
- [ ] **UI5-20 [EXPLICIT, U5]** Drill financial totals to their contributing transactions.
- [ ] **UI5-21 [EXPLICIT, U5]** Exclude Scout balances and simulated profits from financial totals.
- [ ] **UI5-22 [DERIVED, U5]** Filter by account, venue, reporting currency and time interval without mixing populations.
- [ ] **UI5-23 [DERIVED, U5]** Withhold return metrics when valuation intervals, FX or capital attribution are incomplete.
- [ ] **UI5-24 [DERIVED, U5]** Preserve historical interval completeness and explicit valuation cadence in chart selection.
- [ ] **UI5-25 [EXPLICIT, U5]** Filter balances, transactions and reconciliation by account.
- [ ] **UI5-26 [EXPLICIT, U5]** Filter balances, transactions and reconciliation by venue.
- [ ] **UI5-27 [EXPLICIT, U5]** Filter portfolio history by reporting currency and selected time range.
- [ ] **UI5-28 [EXPLICIT, U5]** Drill equity/cash/P&L/fee totals into contributing transactions and source records.
- [ ] **UI5-29 [EXPLICIT, U5]** Visualize gross gains, gross losses, fees and net realized P&L separately.
- [ ] **UI5-30 [EXPLICIT, U5]** Visualize selected historical portfolio values with source/coverage context.
- [ ] **UI5-31 [EXPLICIT, U5]** Expand reconciliation state without placing raw diagnostics in the summary.
- [ ] **UI5-32 [EXPLICIT, U5]** Show opening capital and current cash by currency.
- [ ] **UI5-33 [EXPLICIT, U5]** Show current equity and available trading capital.
- [ ] **UI5-34 [EXPLICIT, U5]** Show reserved capital, deployed capital and utilization separately.
- [ ] **UI5-35 [EXPLICIT, U5]** Show gross realized P&L, net realized P&L and unrealized P&L separately.
- [ ] **UI5-36 [EXPLICIT, U5]** Show paid fees and estimated exit fees separately.
- [ ] **UI5-37 [EXPLICIT, U5]** Show contributions/withdrawals and current/maximum drawdown.
- [ ] **UI5-38 [EXPLICIT, U5]** Show equity curve, cumulative net P&L, daily/weekly returns and drawdown histories.
- [ ] **UI5-39 [EXPLICIT, U5]** Show capital utilization, fees-over-time, cash and position-exposure histories.
- [ ] **UI5-40 [EXPLICIT, U5]** Show financial evidence epoch, source/ledger cursors and snapshot timestamps.
- [ ] **UI5-41 [EXPLICIT, U5]** Show independent execution, fee, cash-movement and contribution coverage.
- [ ] **UI5-42 [EXPLICIT, U5]** Show FX coverage/freshness and complete/incomplete interval coverage.
- [ ] **UI5-43 [EXPLICIT, U5]** Show source attribution and provenance limitations.
- [ ] **UI5-44 [EXPLICIT, U5]** Drill mismatches and missing evidence to affected source records and trades.
- [ ] **UI5-45 [EXPLICIT, U5]** Distinguish match probes from settled executions and flat cash from profitable trading.
- [ ] **UI5-46 [EXPLICIT, U5]** Do not claim independent reconciliation from agreement between projections of one ledger.
- [ ] **UI5-47 [EXPLICIT, U5]** Account for contributions/withdrawals in returns from authoritative financial contracts.
- [ ] **UI5-48 [EXPLICIT, U5]** Count fees once in net return and present display magnitudes without re-subtraction.

## 26. Capital Allocation widget

- [ ] **UI6-01 [EXPLICIT, U6]** Read-only allocation; no manual strategy/horizon budgets; reuse authoritative shared allocator contract.
- [ ] **UI6-02 [EXPLICIT, U6]** Shared utilization bar shows eligible pool/cap/deployed/reserved/available/utilization; daily flow, exploration, slots and binding constraints separately.
- [ ] **UI6-03 [EXPLICIT, U6]** Allocation/Candidates/History group by account/venue/strategy/symbol/combined/horizon/direction/policy; no double-counting/shared permanent budgets.
- [ ] **UI6-04 [EXPLICIT, U6]** Candidate rows show rank/eligibility/edge/confidence/evidence/proposed amount/mode/reason/constraint/time/source; proposal is not committed capital.
- [ ] **UI6-05 [EXPLICIT, U6]** Clickable blocker counts, historical utilization and constrained/unused capital; valid idle cash and Scout capacity semantics.
- [ ] **UI6-06 [DERIVED, U6]** Distinguish unavailable, zero, stale, unallocated and non-attributable values; no inferred zeros.
- [ ] **UI6-07 [EXPLICIT, U6]** Show eligible pool and cap separately.
- [ ] **UI6-08 [EXPLICIT, U6]** Show deployed, reserved, available and utilized capital in a shared utilization bar.
- [ ] **UI6-09 [EXPLICIT, U6]** Show daily flow, exploration, slots and binding constraints as distinct metrics.
- [ ] **UI6-10 [EXPLICIT, U6]** Provide Allocation, Candidates and History tabs.
- [ ] **UI6-11 [EXPLICIT, U6]** Group allocation by account, venue, strategy, symbol, combined context, horizon, direction and policy.
- [ ] **UI6-12 [EXPLICIT, U6]** Show candidate rank, eligibility, edge, confidence, evidence, proposed amount, mode, reason, constraint, time and source.
- [ ] **UI6-13 [EXPLICIT, U6]** Label candidate amount as proposal rather than committed capital.
- [ ] **UI6-14 [EXPLICIT, U6]** Drill blocker counts, historical utilization and constrained/unused capital.
- [ ] **UI6-15 [EXPLICIT, U6]** Explain valid idle cash and Scout capacity semantics.
- [ ] **UI6-16 [DERIVED, U6]** Filter by period and supported opportunity context while preserving shared-pool totals.
- [ ] **UI6-17 [DERIVED, U6]** Ensure grouping views do not duplicate shared/permanent strategy budgets.
- [ ] **UI6-18 [EXPLICIT, U6]** Show base/effective budgets, multipliers, utilization, reservations, idle reasons and marginal opportunity value.
- [ ] **UI6-19 [EXPLICIT, U6]** Show ranking, eligibility, evidence gaps and rejection rationale.
- [ ] **UI6-20 [EXPLICIT, U6]** Keep allocation view read-only and source it from the authoritative allocator.
- [ ] **UI6-21 [EXPLICIT, U6]** Filter allocation by account and venue.
- [ ] **UI6-22 [EXPLICIT, U6]** Filter allocation by strategy, symbol and combined strategy/symbol.
- [ ] **UI6-23 [EXPLICIT, U6]** Filter allocation by horizon, direction and policy.
- [ ] **UI6-24 [EXPLICIT, U6]** Drill candidate and constraint rows to their originating opportunity and decision evidence.
- [ ] **UI6-25 [EXPLICIT, U6]** Visualize deployed, reserved and available capital in one shared-pool utilization bar.
- [ ] **UI6-26 [EXPLICIT, U6]** Visualize binding and idle-capital reasons without treating candidate proposals as reservations.

## 27. Strategy Performance widget

- [ ] **UI7-01 [EXPLICIT, U7]** Separate AutoTrader/Scout modes and Performance/Heatmap/History views.
- [ ] **UI7-02 [EXPLICIT, U7]** Summary reports qualified outcome count, net P&L/ simulated return, win rate, PF, expectancy and effective evidence only when supported.
- [ ] **UI7-03 [EXPLICIT, U7]** Sort/group by venue, strategy, symbol, pair, profile/version, horizon, direction, regime and strict/exploratory; retain inactive cohorts/exclusions.
- [ ] **UI7-04 [EXPLICIT, U7]** Metrics cover gross/net, win/PF/expectancy/uncertainty, win/loss/payoff/breakeven, fees/slippage, risk/drawdown, capital-hours, holding/time-to-profit, MFE/MAE/capture/giveback, samples/confidence/freshness/eligibility.
- [ ] **UI7-05 [EXPLICIT, U7]** Visuals include diverging win/loss/payoff bars, selectable heatmap and historical net performance/expectancy/drawdown/comparisons.
- [ ] **UI7-06 [EXPLICIT, U7]** Strict/exploratory comparisons use comparable cohort/windows/regime/cost basis.
- [ ] **UI7-07 [EXPLICIT, U7]** Metric drills reach trades/outcomes and profile/decision/execution/allocation/evidence/promotion context.
- [ ] **UI7-08 [EXPLICIT, U7]** Unreconciled/ineligible observations are excluded from qualified metrics with reasons; descriptive observations are not promoted/ranked as validated; Scout never ranks actual strategies.
- [ ] **UI7-09 [EXPLICIT, U7]** Provide Performance, Heatmap and History tabs with separate AutoTrader and Scout modes.
- [ ] **UI7-10 [EXPLICIT, U7]** Show qualified outcome count, net P&L/simulated return, win rate, profit factor, expectancy and effective evidence only when supported.
- [ ] **UI7-11 [EXPLICIT, U7]** Sort/group by venue, strategy, symbol, pair, profile/version, horizon, direction, regime and strict/exploratory mode.
- [ ] **UI7-12 [EXPLICIT, U7]** Retain inactive cohorts and disclose exclusions.
- [ ] **UI7-13 [EXPLICIT, U7]** Show gross/net outcomes, win/loss/payoff/breakeven and uncertainty.
- [ ] **UI7-14 [EXPLICIT, U7]** Show fees/slippage, risk/drawdown and capital-hours.
- [ ] **UI7-15 [EXPLICIT, U7]** Show holding/time-to-profit, MFE/MAE, capture and giveback.
- [ ] **UI7-16 [EXPLICIT, U7]** Show samples, confidence, freshness and eligibility.
- [ ] **UI7-17 [EXPLICIT, U7]** Visualize win/loss/payoff with diverging bars.
- [ ] **UI7-18 [EXPLICIT, U7]** Provide selectable performance heatmaps.
- [ ] **UI7-19 [EXPLICIT, U7]** Provide selectable historical net performance, expectancy, drawdown and comparison charts.
- [ ] **UI7-20 [EXPLICIT, U7]** Compare strict/exploratory only on comparable cohort, time window, regime and cost basis.
- [ ] **UI7-21 [EXPLICIT, U7]** Drill each metric to trades/outcomes and profile context.
- [ ] **UI7-22 [EXPLICIT, U7]** Drill profile and decision context.
- [ ] **UI7-23 [EXPLICIT, U7]** Drill execution, allocation, evidence and promotion context.
- [ ] **UI7-24 [EXPLICIT, U7]** Exclude unreconciled/ineligible observations from qualified metrics with reasons.
- [ ] **UI7-25 [EXPLICIT, U7]** Keep Scout ranking and descriptive evidence distinct from validated actual-strategy ranking.
- [ ] **UI7-26 [EXPLICIT, U7]** Filter/group performance by venue.
- [ ] **UI7-27 [EXPLICIT, U7]** Filter/group performance by strategy and symbol.
- [ ] **UI7-28 [EXPLICIT, U7]** Filter/group performance by strategy-symbol pair and profile/version.
- [ ] **UI7-29 [EXPLICIT, U7]** Filter/group performance by horizon, direction and regime.
- [ ] **UI7-30 [EXPLICIT, U7]** Filter/group performance by strict/exploratory cohort and AutoTrader/Scout population.
- [ ] **UI7-31 [EXPLICIT, U7]** Drill heatmap cells to matching outcome records.
- [ ] **UI7-32 [EXPLICIT, U7]** Drill historical chart points to matching time-window outcomes.
- [ ] **UI7-33 [EXPLICIT, U7]** Drill performance rows to decision, execution, allocation and evidence records.
- [ ] **UI7-34 [EXPLICIT, U7]** Keep win-rate, profit-factor and expectancy denominators qualified by included/excluded outcomes.
- [ ] **UI7-35 [EXPLICIT, U7]** Show uncertainty and effective-sample basis alongside comparative metrics.
- [ ] **UI7-36 [EXPLICIT, U7]** Provide selectable historical periods and comparable cohort windows.
- [ ] **UI7-37 [EXPLICIT, U7]** Display risk-adjusted measures only when valuation and capital-attribution evidence supports them.
- [ ] **UI7-38 [EXPLICIT, U7]** Use compact sortable performance tables and heatmaps.
- [ ] **UI7-39 [EXPLICIT, U7]** Show fees distinctly from gross gains/losses and net returns.
- [ ] **UI7-40 [DERIVED, U7]** Preserve filter and grouping state when drilling and returning from a metric.
- [ ] **UI7-41 [EXPLICIT, U7/M3]** Show net expectancy and profit factor.
- [ ] **UI7-42 [EXPLICIT, U7/M3]** Show average net win/loss and break-even win rate.
- [ ] **UI7-43 [EXPLICIT, U7/M3]** Show gross/net outcome rates, costs and valid denominators.
- [ ] **UI7-44 [EXPLICIT, U7/M3]** Show Sharpe, Sortino and Calmar only from suitable authoritative valuation intervals.
- [ ] **UI7-45 [EXPLICIT, U7/M3]** Show maximum drawdown, annualized volatility and downside deviation.
- [ ] **UI7-46 [EXPLICIT, U7/M3]** Show rolling 7-, 30- and 90-day results where coverage supports them.
- [ ] **UI7-47 [EXPLICIT, U7/M3]** Show sample count, duration, interval completeness, cost basis and capital attribution.
- [ ] **UI7-48 [EXPLICIT, U7/M3]** Show risk-free assumption, annualization convention, statistical suitability and supported uncertainty method.
- [ ] **UI7-49 [EXPLICIT, U7/M3]** Withhold undefined, zero-variance, short, sparse or irregular metrics with reason; never show zero/infinity as substitute.
- [ ] **UI7-50 [EXPLICIT, U7/M3]** Use risk-adjusted results with expectancy, uncertainty, cost, liquidity, drawdown, correlation and out-of-sample stability; do not optimize Sharpe alone.
- [ ] **UI7-51 [EXPLICIT, U7]** Show average winner/loser, payoff and breakeven metrics.
- [ ] **UI7-52 [EXPLICIT, U7]** Show return on capital-hours and capital efficiency.
- [ ] **UI7-53 [EXPLICIT, U7]** Show signal freshness and eligibility alongside performance evidence.
- [ ] **UI7-54 [EXPLICIT, U7]** Keep AutoTrader and Scout observation populations separate in all aggregate, ranking and comparison views.
- [ ] **UI7-55 [EXPLICIT, M15.1/U7]** Provide a read-only Learned Exit Policies view within the approved operator surface.
- [ ] **UI7-56 [EXPLICIT, M15.1/U7]** Show policy exchange, symbol, strategy, profile version and supported direction/regime.
- [ ] **UI7-57 [EXPLICIT, M15.1/U7]** Show stop, target, maximum hold, trailing/profit protection, planned reward/risk and parameter source.
- [ ] **UI7-58 [EXPLICIT, M15.1/U7]** Show effective samples, validation status, last evaluation and promotion state.
- [ ] **UI7-59 [EXPLICIT, M15.1/U7]** Drill policy to prior/candidate values, path evidence, What-if results and sensitivity heatmaps.
- [ ] **UI7-60 [EXPLICIT, M15.1/U7]** Drill policy to winner/loser transitions, out-of-sample validation, promotion history and accept/reject reasons.

## 28. Learning & Evidence Acquisition widget

- [ ] **UI8-01 [EXPLICIT, U8]** Read-only by default; autonomous acquisition prioritization, not manual Scout commissioning; summary and Evidence/Activity/History/Promotion views.
- [ ] **UI8-02 [EXPLICIT, U8]** Evidence matrix groups context and shows raw/effective current/required samples/windows, coverage, confidence, freshness, missing ranges, gap/root, priority, blocked decision, accepted gain, heartbeat and evaluation times.
- [ ] **UI8-03 [EXPLICIT, U8]** Activity shows all acquisition states, method/job/progress/evaluation/retry/recovery/blocker; states need not be sequential. Verified bounded sub-scope 2026-11-30: durable filtered request state totals survive SQLite restart and remain exact beyond the 100-row detail cap; React Activity renders the authoritative totals and omitted count. Tests `evidence_request_status_totals_survive_restart_and_respect_filters_before_cap`, `evidence_request_status_totals_include_rows_omitted_from_first_page`, `LearningEvidenceWidgetModel.test.ts`, and `LearningEvidenceWidget.test.ts` pass; full Learning 225 library + 1 HTTP, TypeScript check and Prettier pass. Full requirement remains incomplete because worker progress/recovery details and natural transitions are not source-backed.
- [ ] **UI8-04 [EXPLICIT, U8]** Scout effectiveness distinguishes active/completed/accepted/excluded, acceptance, effective gain/outcome, gaps resolved and promoted profiles; actual AutoTrader evidence remains attributed.
- [ ] **UI8-05 [EXPLICIT, U8]** History shows effective growth/coverage/accepted gain/acquisition cost/completion/resolution; promotion explains changes, blockers, strict activation and reconciled follow-up.
- [ ] **UI8-06 [EXPLICIT, U8]** Preserve configurable signal replay/performance, missed-opportunity, skipped audit, forecast accuracy, strength/outcomes, paired markouts, walk-forward, parameter sensitivity, profile comparison and Scout research with provenance/coverage.
- [ ] **UI8-07 [DERIVED, U8]** Never infer absent ranges, worker health, acceptance or promotion from cumulative activity/sample totals.
- [ ] **UI8-08 [EXPLICIT, U8]** Provide summary, Evidence, Activity, History and Promotion views.
- [ ] **UI8-09 [EXPLICIT, U8]** Keep the widget read-only by default; expose autonomous acquisition priority rather than manual Scout commissioning.
- [ ] **UI8-10 [EXPLICIT, U8]** Group evidence matrix by decision context.
- [ ] **UI8-11 [EXPLICIT, U8]** Show raw/effective current and required samples/windows, coverage, confidence, freshness and missing ranges.
- [ ] **UI8-12 [EXPLICIT, U8]** Show gap/root cause, priority, blocked decision, accepted gain, heartbeat and evaluation times.
- [ ] **UI8-13 [EXPLICIT, U8]** Show all acquisition states, methods, jobs, progress, evaluation, retry, recovery and blocker.
- [ ] **UI8-14 [EXPLICIT, U8]** Allow non-sequential acquisition states; do not imply every job follows one fixed linear workflow.
- [ ] **UI8-15 [EXPLICIT, U8]** Show Scout active/completed/accepted/excluded, acceptance, effective gain/outcome, resolved gaps and promoted profiles.
- [ ] **UI8-16 [EXPLICIT, U8]** Preserve actual AutoTrader evidence attribution separately from Scout evidence.
- [ ] **UI8-17 [EXPLICIT, U8]** Show history for effective growth, coverage, accepted gain, acquisition cost, completion and resolution.
- [ ] **UI8-18 [EXPLICIT, U8]** Explain promotion changes, blockers, strict activation and reconciled follow-up.
- [ ] **UI8-19 [EXPLICIT, U8]** Preserve configurable signal replay/performance and missed-opportunity research.
- [ ] **UI8-20 [EXPLICIT, U8]** Preserve skipped-decision audit, forecast accuracy and strength/outcome research.
- [ ] **UI8-21 [EXPLICIT, U8]** Preserve paired markouts, walk-forward, parameter sensitivity and profile comparison.
- [ ] **UI8-22 [EXPLICIT, U8]** Preserve Scout research with provenance and coverage.
- [ ] **UI8-23 [DERIVED, U8]** Drill every evidence/activity aggregate to matching records with filters preserved.
- [ ] **UI8-24 [DERIVED, U8]** Distinguish worker health, ranges, acceptance and promotion from incomplete aggregate totals.
- [ ] **UI8-25 [EXPLICIT, U8]** Show accepted evidence gains independently from collection activity.
- [ ] **UI8-26 [EXPLICIT, U8]** Filter evidence coverage by strategy, symbol, timeframe, direction and regime.
- [ ] **UI8-27 [EXPLICIT, U8]** Filter acquisition activity by state, method, job and time.
- [ ] **UI8-28 [EXPLICIT, U8]** Filter history and promotion records by profile/version and evaluation period.
- [ ] **UI8-29 [EXPLICIT, U8]** Drill gap/root-cause summaries to exact missing ranges and blocked decisions.
- [ ] **UI8-30 [EXPLICIT, U8]** Drill activity states to job attempts, retries, recovery and blocker records.
- [ ] **UI8-31 [EXPLICIT, U8]** Drill accepted gain to accepted evidence records and affected coverage.
- [ ] **UI8-32 [EXPLICIT, U8]** Drill promotion state to candidate, validation, decision snapshot and subsequent outcome evidence.
- [ ] **UI8-33 [EXPLICIT, U8]** Visualize current/required effective evidence and coverage compactly.
- [ ] **UI8-34 [EXPLICIT, U8]** Visualize acquisition progress and accepted evidence gain separately.
- [ ] **UI8-35 [EXPLICIT, U8]** Visualize profile eligibility/blockers without inferring a promotion.
- [ ] **UI8-36 [EXPLICIT, U8]** Preserve evaluation and acquisition history with timestamps, provenance and freshness.
- [ ] **UI8-37 [EXPLICIT, U8]** Expose last and next evaluation times and last progress time.
- [ ] **UI8-38 [EXPLICIT, U8]** Expose last worker heartbeat and last decision independently.
- [ ] **UI8-39 [EXPLICIT, U8]** Expose recovery action and blocker for stalled/failed work.
- [ ] **UI8-40 [EXPLICIT, U8]** Distinguish queued, collecting, waiting-for-market, capacity-blocked, stale/stalled, failed, excluded, completed, accepted and resolved states.

## 29. Excursions & Exit Analysis widget

- [ ] **UI9-01 [EXPLICIT, H]** Independently addable research surface for excursion/exit cohorts, metrics and source-qualified paths.
- [ ] **UI9-02 [EXPLICIT, H]** Show chronological executable post-exit curves and 100ms–60m/strategy-horizon windows with completeness and cohort denominators.
- [ ] **UI9-03 [EXPLICIT, H]** Separate barrier touches from terminal outcomes; report winner→loser/loser→winner, breakeven and uncertainty by original cohort.
- [ ] **UI9-04 [EXPLICIT, H]** Offer research-only SL/TP/hold/trailing/breakeven/profit-protection What-if with chronological execution assumptions.
- [ ] **UI9-05 [EXPLICIT, H]** Compare same eligible cohort, original/alternative net P&L, PF/payoff/expectancy-R/holding/capital efficiency and independent-trade vs portfolio replay.
- [ ] **UI9-06 [EXPLICIT, H]** Heatmap/path/trade/post-exit drill-downs preserve identity, source, fees, executable side and coverage.
- [ ] **UI9-07 [DERIVED, H]** Incomplete, unavailable and uncertain paths remain excluded or explicitly bounded; no passive-fill inference or automatic promotion.
- [ ] **UI9-08 [EXPLICIT, H]** Provide independently addable Excursions & Exit Analysis research view.
- [ ] **UI9-09 [EXPLICIT, H]** Select excursion/exit cohorts and source-qualified metrics.
- [ ] **UI9-10 [EXPLICIT, H]** Show chronological executable post-exit curves with completeness and cohort denominators.
- [ ] **UI9-11 [EXPLICIT, H]** Expose 100ms, 500ms, 1s, 5s and extended 60-minute/strategy-horizon observations where available. Active-position 1s source-cadence verification passes. Partial post-exit UI exposure now includes continuation best/worst/missed returns, extended-path status and path horizon/completeness details; immediate checkpoint attribution, full post-exit cadence lineage, strategy horizons beyond 60 minutes and browser acceptance remain open under `sbe_ts-c7ag.1` and `sbe_ts-q8or.11.20`.
- [ ] **UI9-12 [EXPLICIT, H]** Separate barrier touches from terminal outcomes.
- [ ] **UI9-13 [EXPLICIT, H]** Show winner-to-loser and loser-to-winner transitions by original cohort.
- [ ] **UI9-14 [EXPLICIT, H]** Show breakeven and uncertain states with complete-window denominators.
- [ ] **UI9-15 [EXPLICIT, H]** Provide research-only controls for SL, TP, hold, trailing, breakeven and profit protection.
- [ ] **UI9-16 [EXPLICIT, H]** Replay first valid exit chronologically with costs, liquidity, partial fills and uncertainty; do not infer passive fill from price touch.
- [ ] **UI9-17 [EXPLICIT, H]** Compare same eligible cohort and show original/alternative P&L, PF, payoff, expectancy/R, holding and capital efficiency.
- [ ] **UI9-18 [EXPLICIT, H]** Separate trade replay from chronological portfolio replay and drill heatmaps, individual paths and post-exit curves.
- [ ] **UI9-19 [EXPLICIT, H]** Filter excursion/exit analysis by strategy, symbol, direction, regime, profile and original outcome cohort.
- [ ] **UI9-20 [EXPLICIT, H]** Filter paths by observation horizon and completeness state.
- [ ] **UI9-21 [EXPLICIT, H]** Drill cohort metrics and heatmap cells to exact trades and chronological source paths.
- [ ] **UI9-22 [EXPLICIT, H]** Show gross/net MFE and MAE, immutable initial risk/R and profit capture/giveback as distinct metrics. Closed Positions table now renders gross excursions directly; backend lifetime summary contains cost-qualified net extrema, initial-risk/R, capture and giveback when source complete, otherwise null plus explicit reason. The existing drill-down maps the full evidence. React tests pass 26/26 and deterministic cost/partial-size fixture passes. Research-cohort aggregation and empirical/runtime acceptance remain open.
- [ ] **UI9-23 [EXPLICIT, H]** Show time-to-extreme, time-to-first-profit and signal decay as distinct metrics where supported.
- [ ] **UI9-24 [EXPLICIT, H]** Show post-exit curve with executable side, fees, source cadence and completeness. The durable worker/API and Outcomes/Excursions models carry source-identified post-exit observations, horizon/completeness state, and best/worst/missed return summaries. The Excursions Trade replay now reuses the existing Closed Positions chart for continuous executable gross return from entry through exit and extended observations, with entry/exit/original/extended extrema markers and explicit post-exit progress plus missed/adverse/avoided movement summaries. Exact fee-aware extended MFE/MAE remain separately displayed; full per-quote fee/cadence lineage on the continuation table, browser acceptance and natural path completion remain open (`sbe_ts-c7ag.1`, `sbe_ts-q8or.11.20`).
- [ ] **UI9-25 [EXPLICIT, H]** Show barrier touch and terminal outcome as distinct visual encodings.
- [ ] **UI9-26 [EXPLICIT, H]** Show winner-to-loser and loser-to-winner counts/rates by original cohort.
- [ ] **UI9-27 [EXPLICIT, H]** Show complete-window denominator and breakeven/uncertain outcome cohorts.
- [ ] **UI9-28 [EXPLICIT, H]** Keep What-if controls research-only with no trading-configuration write path.
- [ ] **UI9-29 [EXPLICIT, H]** Expose replay assumptions, source resolution and unavailable/interpolated intervals before interpreting results.
- [ ] **UI9-30 [EXPLICIT, H]** Compare original versus alternative P&L, PF, payoff, expectancy/R, holding and capital efficiency for the same cohort.
- [ ] **UI9-31 [EXPLICIT, H]** Separate independent-trade replay outputs from portfolio-sequence replay outputs.
- [ ] **UI9-32 [EXPLICIT, H]** Drill a parameter heatmap cell to replayed trades and source paths.
- [ ] **UI9-33 [EXPLICIT, H]** Provide Overview, Continuation, Transitions, Sensitivity and Trade Replay views.
- [ ] **UI9-34 [EXPLICIT, H]** Provide filters for observation period and supported strategy/cohort.
- [ ] **UI9-35 [EXPLICIT, H]** Select a metric and compare original with alternative replay values.
- [ ] **UI9-36 [EXPLICIT, H]** Select stop-loss, take-profit, maximum-hold and trailing/protection replay parameters independently.
- [ ] **UI9-37 [EXPLICIT, H]** Visualize original win/loss/breakeven cohorts and barrier transitions separately.

## 30. Shared UI architecture, responsiveness, interactions and saved layouts

- [ ] **UIX-01 [EXPLICIT, U/Q]** All generic design tokens, typography, spacing, tables, controls, bars, heatmaps, charts, tooltips, drilldowns and state visuals belong in `ui-platform`; trading logic/contracts stay in `react-app`.
- [ ] **UIX-02 [EXPLICIT, U/Q]** Dependency direction is react-app → ui-platform; shared APIs remain domain-agnostic and independently tested.
- [ ] **UIX-03 [EXPLICIT, U]** Every widget has tested instance-owned Model lifecycle for subscriptions, cancellation, filters, sorting, pagination, drilldown, persistence, error and cleanup; TSX remains thin.
- [ ] **UIX-04 [EXPLICIT, U/Q]** Widgets are independently addable/removable, support multiple instances, drag/drop/resize and preserve saved configuration/layout.
- [ ] **UIX-05 [EXPLICIT, U/Q]** Compact hierarchy, aligned numeric columns, tabular figures, appropriate precision, purposeful charts, progressive disclosure and shared responsive tokens match approved PNG/HTML references.
- [ ] **UIX-06 [EXPLICIT, U/H]** Small/medium/large widths, long names, expanded rows, mixed outcomes, missing data and multiple instances render without overlap or unwanted horizontal overflow.
- [ ] **UIX-07 [EXPLICIT, U]** Shared loading/stale/empty/unavailable/error/truncated/not-applicable states distinguish zero from missing.
- [ ] **UIX-08 [EXPLICIT, U]** Aggregate clicks drill into matching records, then details; back preserves filters and selection semantics.
- [ ] **UIX-09 [EXPLICIT, U]** Retired widget types are removed from catalog only after equivalent integrity; saved references are preserved and render non-destructive unavailable/compatibility state until manual operator action.
- [ ] **UIX-10 [EXPLICIT, U]** Keep unrelated market widgets; market-data exchange and execution venue/account are separate dimensions.
- [ ] **UIX-11 [EXPLICIT, H]** Browser acceptance uses populated deterministic fixtures plus runtime data; compare screenshots to supplied references at small/medium/large sizes and inspect actual screenshots.
- [ ] **UIX-12 [DERIVED, U]** Test accessibility, keyboard interactions, resize, sorting/filtering, lifecycle cancellation, persistence and independent state where applicable.
- [ ] **UIX-13 [EXPLICIT, U/Q]** Keep generic tokens, typography, spacing, semantic colors and reusable presentation components in ui-platform.
- [ ] **UIX-14 [EXPLICIT, U/Q]** Keep trading business calculations, contracts, API requests and application state in react-app.
- [ ] **UIX-15 [EXPLICIT, U/Q]** Preserve one-way react-app → ui-platform dependency and independently test shared generic components.
- [ ] **UIX-16 [EXPLICIT, U]** Every application view has tested Model.ts lifecycle ownership; TSX binds presentation and commands only.
- [ ] **UIX-17 [EXPLICIT, U]** Models own requests/subscriptions, filters/sort/pagination, navigation, persistence, errors, cancellation, recovery and cleanup.
- [ ] **UIX-18 [EXPLICIT, U/H]** Preserve existing dashboard drag/drop/resize/save and multiple independent instances; do not migrate or rewrite saved layouts automatically.
- [ ] **UIX-19 [EXPLICIT, U/Q]** Use compact aligned tables, right-aligned numeric columns and tabular numeric typography.
- [ ] **UIX-20 [EXPLICIT, U/Q]** Keep summary-first hierarchy and expandable technical detail.
- [ ] **UIX-21 [EXPLICIT, U/Q]** Use generic shared sort/filter/table/chart/tab/time-range/tooltip/empty/loading/stale/error components where available.
- [ ] **UIX-22 [EXPLICIT, U/Q]** Keep generic reusable UI components free of trading terms, calculations, service contracts and domain state.
- [ ] **UIX-23 [EXPLICIT, U]** Support independently persisted instance filters, grouping, time range and selected view.
- [ ] **UIX-24 [EXPLICIT, U]** Suspend hidden-widget work, cancel superseded requests and ignore late responses.
- [ ] **UIX-25 [EXPLICIT, U]** Make activation and cleanup safe under repeated lifecycle calls and React Strict Mode.
- [ ] **UIX-26 [EXPLICIT, U]** Keep widgets adaptable to their allocated dashboard size, with summary prioritized at smaller sizes.
- [ ] **UIX-27 [EXPLICIT, Q]** Use compact spacing, aligned labels, semantic colors and appropriate instrument precision.
- [ ] **UIX-28 [EXPLICIT, Q]** Provide accessible keyboard interactions for controls and drill-down navigation.
- [ ] **UIX-29 [EXPLICIT, Q]** Test sorting/filtering, cancellation, persistence and independent instance state.
- [ ] **UIX-30 [EXPLICIT, H/Q]** Validate small/medium/large sizes with populated and runtime data and inspect screenshots against approved PNG references.

## 31. Cross-system integration and autonomous feedback loops

- [ ] **CI-01 [EXPLICIT, I]** Deterministic harness exercises actual production business logic with recorded feeds, controlled clocks/seeds and simulated transport/exchange boundaries.
- [ ] **CI-02 [EXPLICIT, I]** Maintain requirement-to-test matrix with owners, fixtures, expected outcomes and CI result; independent review critical assertions.
- [ ] **CI-03 [EXPLICIT, I]** Exercise end-to-end lifecycle from signal through durable accepted Learning and rendered authoritative UI. The deterministic backend lifecycle now passes with the exact Learning-produced persisted certificate flowing through the public Learning snapshot, Strategy profile adapter, AutoTrader certificate resolver and strict allocation, then Paper/PM execution, settlement, reconciliation, Learning feedback and restart. Learning producer test and AutoTrader lifecycle test pass 1/1 each. Tests use isolated state. Rendered UI, deployment/runtime and natural empirical acceptance remain outstanding. Cross-system regression rerun 2026-12-01 after the PM operational-position response change: production_entry_exit_persist_in_real_position_management_ledger_across_restart passes 1/1 (16.38s), retaining exact Learning-generated certificate flow and full feedback/restart path. Cross-system revalidation 2026-12-01 after Learning scheduler and PM trade-position changes: the exact-certificate production_entry_exit_persist_in_real_position_management_ledger_across_restart passes 1/1 in 16.40s.
- [ ] **CI-04 [EXPLICIT, I]** Test competing reservations, concurrency, rejection, timeouts, partial fill, close, restart, cancellation race and capital conservation.
- [ ] **CI-05 [EXPLICIT, I]** Test evidence recovery, worker restarts, cache overflow, transport disconnect, persistence errors, pagination, attribution, mode separation and no double counting.
- [ ] **CI-06 [EXPLICIT, I]** Test multi-regime chronology, versioned parameters, sparse/stale/missing/NaN inputs, invalid forecasts, stalls, fallback/abstention, demotion and safe recovery.
- [ ] **CI-07 [EXPLICIT, I]** Validate API and UI against authoritative ledger/reservations/eligibility/evidence and representative browser integration. Current UI regression evidence 2026-12-01: React suite 370/370 across 71 suites, TypeScript project references and targeted Prettier pass; production Vite build succeeds to fresh temporary output (461 modules). Existing default dist cleanup still returns EACCES, so no repo-generated output was touched. API/authoritative-ledger browser integration and runtime acceptance remain open.
- [ ] **CI-08 [DERIVED, M4/M13]** For every autonomous parameter in EN-08, EO-10/11, XP-04/05, HD-03, PS-02 and CA-01/05, evidence acquisition→persistence→ingestion→candidate→evaluation→validation→promotion→publication→consumption→decision→feedback is individually traced; absent links are labeled.
- [ ] **CI-09 [EXPLICIT, I]** Never weaken assertions, delete failing tests or mock away the behavior under test to pass gates.
- [ ] **CI-10 [EXPLICIT, I]** Separate deterministic correctness, runtime activation, empirical profitability and operator approval; integration is not a profitability guarantee.

## 32. Regression, deployment, empirical and operator acceptance

- [ ] **AC-01 [EXPLICIT, I]** Run relevant focused and cumulative regression gates; inspect actual results, assertions, fixtures and exclusions.
- [ ] **AC-02 [EXPLICIT, I]** Verify source revision, dirty/unknown state, image digest, build time, schema/config version, runtime identity, health and restart for deployed artifacts.
- [ ] **AC-03 [EXPLICIT, M/I]** Deployed/runtime behavior is verified independently from source implementation/tests; changed source not deployed remains not deployed.
- [ ] **AC-04 [EXPLICIT, M3/M5/M13]** Empirical claims require qualified net evidence, adequate effective independent samples, chronology, uncertainty and applicable reconciliation.
- [ ] **AC-05 [EXPLICIT, U/H]** Each widget passes data trace, deterministic interactions, actual browser rendering, visual comparison, responsive/scroll, lifecycle, legacy disposition and operator review.
- [ ] **AC-06 [EXPLICIT, H]** Orders & Positions operator approval precedes applying visual language to remaining widgets; final operator acceptance is separately recorded.
- [ ] **AC-07 [DERIVED, I]** Natural-market evidence is pending evidence, not engineering work to wait for; no forced trade or market condition.
- [ ] **AC-08 [EXPLICIT, M/I]** Preserve Paper-only mode and safety settings; no live behavior/config, deployment or runtime mutation without separate authorization.
- [ ] **AC-09 [EXPLICIT, M/I]** Current status reports unaccepted performance evidence as unaccepted and distinguishes local mock benchmarks from production/load acceptance.
- [ ] **AC-10 [DERIVED, audit]** Audit every requirement against source, tests, retained results, Beads and runtime/deployment evidence; source presence or issue closure alone is insufficient.

## 34. Mandatory wave acceptance gates and regressions

- [ ] **WG-00 [EXPLICIT, M]** Step 0 profile/delegation setup remains historical-complete; do not reopen absent material runtime/configuration change.
- [ ] **WG-01 [EXPLICIT, M/I]** Phase 0 records each dependent package's required contract, owner, deterministic fixture, applicable baseline and known failures.
- [ ] **WG-02 [EXPLICIT, M/I]** Phase 0 permits independent work where technically possible; it is not a blanket blocker or acceptance substitute.
- [ ] **WG-03 [EXPLICIT, M/I]** Wave 1A accounting, attribution, persistence, reservation and concurrency regressions pass for each remediated path.
- [ ] **WG-04 [EXPLICIT, M/I]** Wave 1A affected Insights lifecycle metrics reconcile or remain explicitly quarantined.
- [ ] **WG-05 [EXPLICIT, M/I]** Wave 1B diagnostics are reproducible against reconciled evidence with chronological isolation verified.
- [ ] **WG-06 [EXPLICIT, M/I]** Wave 2 completes ENG remediation, freezes instrumentation, and establishes shared evidence/risk contracts.
- [ ] **WG-07 [EXPLICIT, M/I]** Wave 2 active evidence scheduling/recovery and Evidence Coverage UI pass applicable gates.
- [ ] **WG-08 [EXPLICIT, M/I]** Wave 2 order revalidation and exploration deduplication proceed only after their relevant contracts pass.
- [ ] **WG-09 [EXPLICIT, M/I]** Wave 2 Insights diagnostic workload isolation, cancellation and sample-population contract passes.
- [ ] **WG-10 [EXPLICIT, M/I]** Wave 2 canonical financial reconciliation gate passes before dependent statistical evaluation, optimization acceptance or learned-parameter promotion.
- [ ] **WG-11 [EXPLICIT, M/I]** Wave 2 full lifecycle, recovery, evidence acquisition, instrumentation, API/UI and reconciliation suites pass.
- [ ] **WG-12 [EXPLICIT, M/I]** Wave 2 shared latency objectives pass under representative release load, bursts, failures and soak workloads.
- [ ] **WG-13 [EXPLICIT, M/I]** Wave 2 diagnostics concurrent with trading remain bounded and timeout cleanup passes.
- [ ] **WG-14 [EXPLICIT, M/I]** Wave 3 Learning, promotion, forecasts, filters, allocation, risk and circuit-breaker deterministic scenarios pass.
- [ ] **WG-15 [EXPLICIT, M/I]** Wave 3 strict financial reconciliation, trustworthy attribution, eligible evidence and statistical validation pass before optimization acceptance/promotion.
- [ ] **WG-16 [EXPLICIT, M/I]** Wave 3 paired/sequential paper validation and combined-feature interaction evidence are documented against frozen baseline.
- [ ] **WG-17 [EXPLICIT, M/I]** Wave 3 cumulative latency and resource regression checks pass.
- [ ] **WG-18 [EXPLICIT, M/I]** Wave 4 advanced optimization, cumulative regression, load and safety suites pass.
- [ ] **WG-19 [EXPLICIT, I]** Each work package adds focused regression tests and runs relevant prior cumulative gates in CI.
- [ ] **WG-20 [EXPLICIT, I]** Critical assertions receive independent review; record CI run, fixture/config versions, coverage and review evidence.
- [ ] **WG-21 [EXPLICIT, I]** Do not delete failing tests, weaken assertions or mock away behavior under test to pass a gate.
- [ ] **WG-22 [EXPLICIT, I]** Fast-path isolated engineering fixes exclude shared schema/interface, trading behavior and risk-control changes and retain coordinated review.
- [ ] **WG-23 [EXPLICIT, I]** Failed gates block only dependent acceptance, promotion or activation; independent work may continue without bypassing them.
- [ ] **WG-24 [EXPLICIT, I]** Deterministic correctness, runtime activation, empirical profitability and operator approval remain separate acceptance dimensions.

## 33. Additional requirements, proposed and deferred scope

- [ ] **AD-01 [EXPLICIT, M6/U]** Grafana per-symbol feed/worker reliability dashboard exposes freshness, invalid/gap/reconnect and worker state.
- [ ] **AD-02 [EXPLICIT, M6/U]** Grafana deployment traceability dashboard reports artifact provenance/health; unknown provenance is unattested, never inferred from tag.
- [ ] **AD-03 [EXPLICIT, U]** Keep standalone market-data screens outside required v35 operator surface; decision-time context remains in funnel.
- [ ] **AD-04 [EXPLICIT, U]** Preserve unrelated general market widgets and saved views; retirement is non-destructive.
- [ ] **AD-05 [DEFERRED, M16]** Passive stop-loss execution optimization remains deferred; protective exits themselves remain mandatory.
- [ ] **AD-06 [DEFERRED, M99]** Versioned implementation-budget dashboard/CLI is explicitly deferred; no v35 completion requirement.
- [ ] **AD-07 [DEFERRED, M9]** Continuous advanced covariance optimization is deferred to Wave 4 unless existing implementation/evidence supports it.
- [ ] **AD-08 [PROPOSED, audit]** New general-purpose market dashboards beyond retained existing widgets are outside approved v35 scope and require operator approval.
- [ ] **AD-09 [PROPOSED, audit]** Additional autonomous policy parameters or external evidence providers not specified by M/U require operator approval and a separately approved contract.
- [ ] **AD-10 [AUDIT RULE, audit]** Do not silently promote proposed work into the approved denominator or use deferred work to lower completion.
- [ ] **SQ-01 [SCOPE QUESTION, M/I]** Operator to decide whether v35 includes actual OKX spot margin/borrowing leverage support. Approved sources currently require respecting leverage constraints and supported venue constraints only; actual capability is not established. Excluded from denominator pending decision.

## Autonomous parameter chain ledger

This ledger makes the required end-to-end trace explicit; each chain maps to checklist IDs above. Matrix statuses determine what is actually verified.

| Parameter family | Evidence → persistence → Learning/candidate/validation/publication → consumer/decision → feedback | Required IDs | Audit trace distinctions |
|---|---|---|---|
| Entry strength/threshold/timing | Decision-context and markout evidence → durable attributed samples → bounded paired candidates/chronological holdout → validated profile → Strategy/AutoTrader gate → selected/rejected/fill/outcome evidence back | EN-05–08, LE-01–16, CI-08 | hardcoded/bootstrap vs operator set vs learned; learned-but-not-consumed; fallback/abstention; hard safety veto |
| Strategy/regime eligibility | Typed regime/gate evidence → versioned gate contract → candidate/replay validation → named strategy consumer → actual eligibility result and reason → outcome/gap feedback | SE-05/08, EL-01–08, EG-01–08, CI-08 | strategy-specific gate vs unsupported path; fail-closed missing regime; gate output must reach actual evaluator |
| Expected net edge/forecast | Price/flow/cost outcomes by horizon → durable source/cost lineage → calibration/edge candidate and OOS validation → consumer at entry/revalidation/ranking/exit → predicted-vs-realized feedback | EN-01–04/09/10, EO-11, LE-01–16 | strength is not return; stale/unreliable fallback; unknown net edge cannot become positive default |
| Post-only/IOC/offset/lifetime/revalidation/fallback | Successful/partial/failed fills, misses, costs and opportunity window → durable order evidence → fill/adverse-selection/decay/capital-cost comparisons → versioned execution profile → AutoTrader order policy/revalidation → terminal result feedback | EO-01–14, CI-08 | hardcoded wait/offset vs learned; unsupported venue/IOC; mandatory exits take precedence |
| SL/TP/trailing/breakeven/profit protection | Complete executable paths, immutable risk, exact fees and outcomes → persistent exact lineage → chronological candidate evaluation/holdout → profile-owned version/fallback → exit evaluator/barrier → trigger/execution/net outcome feedback | XP-01–10, MM-01–07, WF-01–08 | bootstrap/operator/learned/consumed/fallback/overridden; global hard controls; WP16 deferred |
| Maximum hold/early exit | Signal decay/flow/regime/edge and path outcomes → durable holding lineage → bounded candidate/replay validation → profile → exit evaluator → net outcome/exit attribution feedback | HD-01–05, WF-01–08, LE-01–16 | configured maximum vs learned; fallback and emergency protection |
| Volatility/liquidity/sizing/leverage | Market/volatility/liquidity, balance/collateral and outcomes → versioned risk snapshot → bounded sizing candidates/validation → shared allocator/PM constraints → reservation/order size → realized costs/risk feedback | PS-01–08, CA-01–09, CR-01–06, CI-08 | hard limits/operator config vs learned adjustment; supported leverage/venue; stale fallback |
| Capital allocation | Eligible opportunities, edge, uncertainty, covariance, cost, drawdown and capital/time outcomes → durable opportunity/portfolio state → allocation comparison vs fixed baseline → bounded allocator snapshot → rank/reserve/recycle → portfolio outcome feedback | CA-01–09, PS-02/04–07, PA-02–11, CI-08 | learned vs hard capacity; idle cash reason; shared pool conservation; no per-strategy manual budgets |
| Correlation/exposure | Aligned returns/exposures and event dependence → consistent versioned snapshot → validated cluster risk → allocator/risk consumer → decision/risk result → realized portfolio/outcome dependence feedback | CR-01–06, PS-04–07, CI-08 | rho/hedge data vs effective evidence independence; fallback freshness; advanced covariance deferred |

Each item below must be independently traced; the table is a cross-reference and does not add a duplicate requirement.

| Individual parameter | Requirement ID | Required chain |
|---|---|---|
| Entry strength threshold | EN-11 | evidence → persistence → candidate → chronological validation → promotion/publication → evaluator/AutoTrader consumption → actual gate result → attributed outcome feedback |
| Entry timing/window | EN-12 | same complete chain, with decision-time evidence and missed/accepted opportunity attribution |
| Forecast horizon selection | EN-13 | same complete chain, including calibration and realized outcome by horizon |
| Each enabled entry filter threshold | EN-14 | same complete chain per filter and supported context; no pooled evidence hiding a missing filter chain |
| Post-only versus IOC selection | EO-15 | order/fill/miss evidence → candidate → paired validation → profile → policy selection → terminal outcome feedback |
| Passive price offset | EO-16 | executable price/queue/fill evidence → candidate → validation → profile → selected offset → terminal feedback |
| Entry order lifetime | EO-17 | fill/miss/decay/reservation evidence → candidate → validation → profile → selected lifetime → terminal feedback |
| Post-only fallback to IOC | EO-18 | expiry/revalidation/cost evidence → candidate → validation → profile → fallback decision → terminal feedback |
| Stop-loss distance | XP-11 | complete executable path/risk/cost evidence → Learning/candidate/validation → profile → barrier consumer → trigger/execution/outcome feedback |
| Take-profit distance | XP-12 | same chain independently |
| Trailing activation | XP-13 | same chain independently |
| Trailing distance | XP-14 | same chain independently |
| Breakeven activation | XP-15 | same chain independently |
| Breakeven offset | XP-16 | same chain independently |
| Profit-protection activation | XP-17 | same chain independently |
| Profit-protection giveback | XP-18 | same chain independently |
| Volatility-adjusted protection distance | XP-19 | same chain independently where supported |
| Maximum holding duration | XP-20 | same chain independently; cross-reference HD-03/HD-08 |


## Final V35.5 closure evidence — 2026-12-13

- Revised ordinary performance gates pass on the retained 1ms configuration: p50/p95/p99 22.767/35.448/39.619ms, throughput 35.636/s; original 2/5/10ms and 100/s remain deferred aspirations.
- Concurrent emergency IOC gate passes at local p99 1.491ms over 128 samples under concurrent production entry/persistence load; PM request latency is separately reported.
- Production Scout handler soak passes for 5,000 durable records with restart recovery/idempotency; measured peak DB+WAL growth ~69.8MB, accepted for V35.5 without any numeric storage-cap claim. Durable rows remain disk-backed; resident cache limit is 4,096.
- Final affected Rust suites pass: AutoTrader 567/567, Insights 209/209, Strategy service 388/388.
- PM/Paper Exchange/Learning paired entry/exit/reconciliation/restart acceptance is retained; final FX fixture correction preserves real source identity and freshness. Test mark metadata now matches Paper Exchange's actual 1-second evidence cadence.
- CONT-IB/CONT-FAKEY producer-owned episode is implemented and checkpoint/replay tested. The final integrated AutoTrader lifecycle now passes through persisted PM trailing exit, exact Paper settlement, PM restart/reconciliation and canonical Learning feedback after correcting PM's separate source-backed mark cache; the earlier failure statement is superseded. Focused producer, association idempotency/conflict, Strategy exact-root ingress, Learning replay and quote-FX alignment evidence remains valid. AutoTrader 567/567, PM 139 passed/1 ignored, and the composed lifecycle 1/1 pass. Unsupported detector families remain unassociated.
- No deploy, live DB change, live trade, policy publication, natural-market study, QEPR implementation, or push.
