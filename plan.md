# V35 Current Work-Package Status Matrix

Updated 2026-11-29 12:10 UTC. This is a status index, not a requirements source. The authoritative requirements and acceptance gates remain in [TRADING_IMPROVEMENTS.MD](src/rust/auto_trader/TRADING_IMPROVEMENTS.MD). Historical evidence is retained in the linked Beads records and diagnostic artifacts; see the concise [current handover](research/V35_HANDOVER.md).

## Confirmed constraints

- Keep Paper mode, risk/entry thresholds, Learning gates, saved layouts and historical records unchanged.
- No forced trades, fabricated/backfilled evidence, inferred zeros, profitability claims from incomplete evidence, or spot substitution for futures.
- Implementation, focused tests, runtime activation, empirical acceptance and operator approval are separate gates.
- Coordinator owns the serialized Cargo/build slot. Check Beads assignment and current runtime before resuming interrupted work.
- Do not commit, push, reset or revert without explicit authorization. Preserve pre-existing working-tree edits.

## Outstanding work packages

| Beads | Area / state | Outstanding requirement | Latest evidence / validation |
|---|---|---|---|
| `sbe_ts-q8or` / `.11` | Nine-widget UI; active epic | Complete per-widget data trace, model lifecycle, browser interaction, visual/scroll/responsive checks, legacy replacement and separate operator approval. | UI child notes; [TRADING_IMPROVEMENTS.MD](src/rust/auto_trader/TRADING_IMPROVEMENTS.MD). Full acceptance is not recorded. |
| `sbe_ts-q8or.11.9` | Orders & Positions | Finish frontend mapping and browser/operator review of now-available PM valuation fields; show signal-managed protection without inventing barriers. | PM `/positions/operational` complete for active BTC at 11:12 UTC; source evidence in [handover](research/V35_HANDOVER.md). |
| `sbe_ts-q8or.11.11` and children | Decision Funnel | Finish interaction/coverage acceptance; keep upstream producer loss and distinct stage populations explicitly unknown/independent where no join exists. | Insights tests 17/17; 1h stored-source/identity coverage complete at 11:06, 24h/7d identity partial; upstream loss unknown. Beads child `.11.11.4` records queue-loss limitation. |
| `sbe_ts-q8or.11.20`, `.11.20.1`, `sbe_ts-c7ag.1` | Excursions / What-if | Continue lifetime acquisition; obtain complete fine-cadence paths and post-exit continuation before replay acceptance. Historic gaps cannot be repaired by inference. | BTC path acquiring but epoch/restart gaps; What-if ineligible. AVAX trade 96 pre/post path incomplete; artifact `/tmp/v35-closed-path-96.json`. |
| `sbe_ts-khs0.1` | Scout → Learning; interrupted specialist | Trace same-signal canonical regime/direction/horizon through generated candidate to natural ScoutOutcome and evidence request; verify accepted Learning gain. | Strategy regime tests 2/2; 18 workers healthy; newest cohorts still unknown/default; `/evidence-gains`: 3 blocked, 0 accepted. Diagnostics `/tmp/c7ag-12-*-20261129.json`. |
| `sbe_ts-c7ag.1.3` | Dated-carry lifetime paths; interrupted specialist | Establish exact-contract source-aware transport and maintained executable future book, then bounded dual-leg path persistence/read contract with epochs/cursors/identity. | Adapter in [binance_dated_futures.rs](src/rust/feed_handlers/src/binance_dated_futures.rs) synchronizes snapshot/diffs but is standalone. No consumer; never use spot mark as future leg. |
| `sbe_ts-gu78.1.10` and children | Financial evidence / portfolio reconciliation | Complete durable epoch and contiguous interval coverage; retain independent execution/fee lineage and withhold return series until evidence supports it. | AutoTrader exact fee-lineage test 1/1; Learning incomplete-path gate 1/1; overall financial acceptance remains provisional/not evaluated. See Beads task notes. |
| `sbe_ts-7eeb.1` | FeedHandlers → Insights provenance | Close only with exact same-event downstream receipt/worker continuity evidence or a clearly supported fail-closed contract. Do not add diagnostics without a concrete blocker. | Paired runtime sample showed fresh books, no queue failures/regressions and no current stale defect. Exact Insights receipt cannot be joined; see `/tmp/v35-feedhandler-symbol-provenance-paired.json` and `/tmp/v35-insights-dashboard-paired.json`. |
| `sbe_ts-13b` | Daily audit UI | Verify consumer-visible default lookback satisfies one-hour requirement. | Runtime returned 82 unique fresh rows for exact 1h query; UI default is 10m. Artifact `/tmp/v35-daily-strategy-audit-1h-runtime.json`. |
| `sbe_ts-7eeb` | Paper lifecycle parent | Keep lifecycle/empirical acceptance open until natural trade, protection, exit, settlement, reconciliation and Learning evidence gates pass independently. | Five exploratory Paper trades reported in prior 24h, but strict-lane and full evidence acceptance are not established. Latest gate snapshot `/tmp/v35-autotrader-status-final.json`. |

## Completed implementation / validation checkpoints (not acceptance)

| Area | Evidence |
|---|---|
| Strategy quiet Insights stream | Removed 60s application idle reconnect; focused quiet-stream test 1/1 and Strategy service suite 246/246 at the cited checkpoint. Runtime activation must be confirmed before claiming current deployment. |
| Learning exact cohort handling | Focused directional cohort tests 6/6 and incomplete-path retention/optimizer gate 1/1. Runtime exact-scope assignment and accepted gain remain open. |
| Insights persisted funnel | Focused tests 17/17 including scale and identity cap; runtime route is live, but upstream producer-loss watermark remains unknown. |
| AutoTrader fee provenance | Exact fee-lineage regression 1/1; no historical record was backfilled. |
| Source/style integrity | `just diff-check` passed at cited integration checkpoint. Earlier `rustfmt --check` found pre-existing unrelated `service.rs` drift; latest checkpoint did not run a full regression suite. |

## Immediate sequence

1. Resume `sbe_ts-khs0.1` and `sbe_ts-c7ag.1.3` from current Beads notes; validate existing workspace ownership before editing overlapping files.
2. Continue UI work only against stable source contracts; record browser evidence and operator approval separately.
3. Refresh read-only runtime and empirical evidence at integration boundaries; run focused checks only when relevant source or fixtures changed.
4. Preserve all raw diagnostics; add compact references and limitations to Beads notes. Do not change the master requirements in this status update.

## Archived context

Older chronology was removed from this index, not discarded: retain detailed event history in existing Beads issue notes and diagnostic artifacts referenced there. Do not overwrite or migrate runtime records to make this matrix appear complete.
