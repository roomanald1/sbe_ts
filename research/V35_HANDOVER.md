# V35 Current-State Handover

Updated: 2026-11-29 12:10 UTC. This document supersedes the chronological handover below; prior evidence remains in the cited Beads records and diagnostic artifacts. The authoritative requirements remain in [TRADING_IMPROVEMENTS.MD](../src/rust/auto_trader/TRADING_IMPROVEMENTS.MD).

## Runtime and deployment

- Paper mode remains enabled. Latest checkpoint reports Learning, Insights, AutoTrader and all 18 Scout workers healthy after targeted rebuilds. No risk/entry limits, Learning thresholds, runtime databases, saved layouts or historical rows were changed in this checkpoint.
- AutoTrader is enabled with signal strategies enabled, about $996.50 available, $0 reserved, about $3.50 used, and zero stale candidates. At 12:05 the latest directional XRP `risk-adjusted-trend-portfolio` signal was rejected by its strategy-local BTC regime gate (BTC 59,373.34 vs SMA200 71,765.34); selection/order/fill counts for that cycle were zero. Five exploratory Paper trades were observed in the prior 24h; this does not establish strict-lane trading or lifecycle acceptance.
- Position Management `/positions/operational` was live and complete for the active BTC position at 11:12: fresh executable bid, exposure, net unrealized P&L, breakeven and exact PEx source identity were present. Protection is signal-managed with no fixed barrier; do not infer a protection exception or fallback barrier.
- Decision Funnel RSocket is live. At 11:06, 1h persisted coverage was complete for stored-source and identity counts; 24h/7d identity counts were partial under the safety cap. Producer queue-loss completeness remains unknown. Windows begin at the current store's `completeFrom` boundary and are not backfilled.
- BTC excursion sampling is active, but lifetime coverage remains permanently incomplete across historical restart/epoch gaps. What-if remains ineligible. AVAX trade 96 has incomplete pre-exit and post-exit paths. Do not fabricate historical points.
- No deployment/build/test is currently running according to the last handoff checkpoint. The latest activation was targeted Learning, Insights, AutoTrader, and Scout worker rebuilds; latest reported health was good. No new deployment is authorized by this document.

## Active and interrupted specialist assignments

| Beads | Owner/state at interruption | Handoff |
|---|---|---|
| `sbe_ts-khs0.1` | Learning specialist interrupted | Trace exact same-signal regime from `/live-inputs` through generated candidate to natural `ScoutOutcome`; verify profile/regime/direction/horizon scope and evidence request. |
| `sbe_ts-c7ag.1.3` | Backend/transport specialist interrupted | Resume exact-contract USD-M source-aware transport design; synchronized executable future book must preserve event time, epoch, cursor and identity before dual-leg lifetime path integration. |
| `sbe_ts-q8or.11` and children | UI integration remains open | Orders & Positions frontend mapping/browser acceptance, Decision Funnel interactions/coverage, Excursions and model lifecycle audits remain tracked in child issues. Check Beads before assigning; no active session/lease was present for the two interrupted backend tasks at last checkpoint. |
| `sbe_ts-znbc` | Coordinator, in progress | This document consolidation task. |

## Outstanding defects and evidence dependencies

- **Scout-to-Learning scope and accepted gain** (`sbe_ts-khs0.1`): post-activation cohorts still lacked a canonical regime/numeric-horizon/direction tuple; existing requests were `unknown/default`. `/evidence-gains` had 3 blocked and 0 accepted gains. Raw Scout row totals are not independent effective N. Require a natural source-to-outcome trace and actual accepted Learning gain; retain unknown dimensions when absent.
- **Dated-carry lifetime path** (`sbe_ts-c7ag.1.3`): Binance USD-M snapshot/diff synchronization exists in [binance_dated_futures.rs](../src/rust/feed_handlers/src/binance_dated_futures.rs), but it is standalone and has no maintained executable-book consumer or durable two-leg path. Existing spot transport cannot represent an exact dated future. Do not substitute spot for futures.
- **Excursions / What-if** (`sbe_ts-q8or.11.20`, `.11.20.1`, `sbe_ts-c7ag.1`): current paths accumulate but historical gaps, restarts, missing quote identity and post-exit coverage prevent completeness/replay. Retain lifetime evidence; coarse samples cannot satisfy fine-resolution acceptance.
- **Decision Funnel** (`sbe_ts-q8or.11.11` and children): upstream AutoTrader queue-loss has only process-lifetime aggregate dropped/coalesced counts, without event time or durable Insights linkage. End-to-end upstream completeness and cross-population conversion remain unknown. Keep populations separate; never infer zero activity from empty persisted windows.
- **Orders & Positions UI** (`sbe_ts-q8or.11.9`): PM now exposes complete BTC valuation evidence. Any missing UI values are a frontend contract/model/render defect. Render signal-managed protection accurately; no synthetic barrier/exception.
- **Financial/portfolio acceptance** (`sbe_ts-gu78.1.10` and children): independent settlement evidence exists, but complete contiguous portfolio interval returns and durable epoch/coverage requirements remain separate gates. No profitability claim is supported.
- **FeedHandlers→Insights provenance** (`sbe_ts-7eeb.1`): current paired source/runtime sample showed fresh target books, no queue failures/regressions, and no current stale defect. Exact same-event downstream receipt remains unqueryable; do not equate aggregate publish success with Insights consumption. Historical staleness was not reproduced.
- **Daily audit consumer default** (`sbe_ts-13b`): backend one-hour rows were fresh and queryable, but the Learning Decisions UI defaults to a 10-minute view. Verify the consumer-visible default against the one-hour requirement.

## Latest relevant validation (2026-11-29)

- Learning exact directional cohort tests: 6/6; incomplete-path retention/optimizer gate: 1/1.
- AutoTrader exact fee-lineage regression: 1/1.
- Insights funnel tests: 17/17, including scale and identity-cap cases.
- Strategy regime mapping tests: 2/2; earlier full Strategy service suite for the quiet-stream fix: 246/246. Quiet-stream fix removed the 60-second application idle reconnect and was not deployed at that earlier checkpoint; confirm current activation before claiming runtime acceptance.
- UI focused/browser checks and full widget acceptance remain distinct; full nine-surface operator acceptance is not recorded.
- `just diff-check` passed at the cited integration checkpoint. A specialist reported `rustfmt --check` drift in pre-existing unrelated `service.rs` hunks; the new regime/test hunk was clean. No full regression suite was run at the latest checkpoint.
- Root Cargo build is serialized. The current workspace contains separate FeedHandlers edits; inspect and preserve them before any overlapping source/build work.

## Immediate next actions

1. Read `bd show` and latest notes for `sbe_ts-khs0.1`; resume the same-signal regime-to-ScoutOutcome trace. Require a natural scoped assignment and accepted gain before changing acceptance status.
2. Read `bd show` for `sbe_ts-c7ag.1.3`; establish exact-contract future-book ownership/transport before implementing dual-leg path persistence. Preserve existing source IDs and restart gaps.
3. Inspect `sbe_ts-q8or.11` children and continue UI-only defects that have stable backend contracts; verify browser behavior and mockup/responsive requirements independently from empirical lifecycle gates.
4. Coordinator to refresh read-only runtime evidence, preserve all historical records, run only focused required validation, and update Beads notes with evidence paths. Do not repeat already valid checks unless inputs changed.
5. Update [plan.md](../plan.md) as the compact current work-package matrix; retain detailed evidence in Beads/diagnostics rather than duplicating it here.

## Interrupted operations and safety constraints

- Both backend specialists were safely interrupted after source/test work; no build/deployment was running at handoff. Do not treat an unverified operation as failed or repeat a deployment without checking current Beads notes and runtime first.
- The interrupted Learning task had focused exact-cohort tests but no demonstrated post-activation scoped outcome. The interrupted dated-carry task had source tracing but no approved end-to-end transport implementation.
- Specialist test work did not establish runtime acceptance: source patches, deployed binaries, natural evidence and operator review must each be checked at their own gate.
- Latest focused source changes did not authorize risk-gate changes, forced trades, Learning threshold reductions, runtime DB edits, historical backfills, saved-view migration, or broad service deployment.
- Preserve Paper-only mode, current risk and entry settings, saved layouts, all historical evidence, and fail-closed Learning/financial gates. Do not commit, push, reset or revert without explicit authorization.
- Existing working-tree changes outside this documentation task are user work and must remain untouched.
- At this edit, separate staged/unstaged FeedHandlers changes exist in `src/rust/feed_handlers/src/binance_dated_futures.rs`, `src/rust/feed_handlers/src/lib.rs` and untracked `src/rust/feed_handlers/src/dated_future_book.rs`; they were not inspected or modified as part of this documentation update.

## Evidence index

- Detailed runtime/implementation records: `sbe_ts-q8or`, `sbe_ts-gu78.1.10`, `sbe_ts-khs0.1`, `sbe_ts-c7ag.1.3`, `sbe_ts-7eeb.1`, and children cited above.
- Latest Scout/ Learning diagnostics: `/tmp/c7ag-12-{summary,decision-snapshot,profiles,evidence-requests,evidence-gains}-20261129.json`; Scout funnel response was read-only and not saved as a file.
- Latest AutoTrader snapshot: `/tmp/v35-autotrader-status-final.json`.
- Historical closed path: `/tmp/v35-closed-path-96.json`.
- Feed provenance: `/tmp/v35-feedhandler-symbol-provenance-paired.json`, `/tmp/v35-insights-dashboard-paired.json`, and `logs/insights.log`.
- Full historical evidence remains in Beads notes and referenced diagnostic artifacts; this summary intentionally does not replace or rewrite them.

## Interpretation boundaries

- AutoTrader's latest strategy rejection is one sampled event, not a rolling-window opportunity denominator. Persisted Funnel counts are another event population and must not be divided into a conversion rate without identity-complete joins.
- Five exploratory fills in the prior 24h disprove total inactivity only. They do not prove strict-lane entries, profitability, Learning acceptance or complete lifecycle lineage.
- Fresh position valuation and fee schedule evidence support current marking only. Financial/portfolio acceptance still requires complete contiguous interval evidence and independent reconciliation.
- Scout outcome totals, paired rows, groups and clusters are scoped descriptive counts. They are not global independent sample size or evidence gains.
- A healthy container, passing focused test, sampler heartbeat or growing raw sample count does not prove end-to-end event delivery or path completeness.
- Existing exact path rows are immutable evidence. Missing historical cadence, source identity, epoch continuity or post-exit samples remain explicit gaps.
- Beads records are the durable task-specific chronology. The files listed above are compact pointers to raw diagnostic evidence; retain their contents unchanged.
- If fresh inspection contradicts this handover, record the new timestamped evidence in the owning Beads issue and update only the current summary fields.
