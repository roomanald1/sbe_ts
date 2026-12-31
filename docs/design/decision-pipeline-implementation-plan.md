# Decision Pipeline UI — implementation plan

**Status:** Partially implemented; source-backed UI/API slice is in progress
**Parent Beads issue:** `sbe_ts-usqo`
**Visual reference:** [Decision Pipeline mockup](./decision-pipeline-redesign.html)

## Goal

Replace the current dense Decision Funnel overview with a compact operational flow that answers: **how many decisions entered, where were they blocked, and what entries/exits resulted?** Selecting a blocker opens a right-side drawer with matching decisions and filters. Operators can drill down to gate reasons and strategy entry/exit gate definitions without putting raw IDs or every diagnostic on the default screen.

## Scope

- Rework the persisted AutoTrader Decision Funnel presentation and its existing model/view state.
- Preserve existing time-range and strategy population controls where possible.
- Add blocker-to-decision filtering and the inspect drawer.
- Make count meaning explicit and avoid fabricated joins or totals.
- No live-trading settings, execution behavior, database, or service mutation.
- Do not add backend endpoints unless current read contracts cannot support a required, trustworthy UI behavior. If so, create a separate backend contract task before expanding scope.

## User experience

### Main view

1. Keep the existing time range and strategy scope controls.
2. Remove the funnel bars that display repeated `Unknown`, the generic status banner, and redundant summary charts from the first screen.
3. Render a horizontal flow with these stages:
   - **Market-data events**
   - **Strategy evaluations**
   - **Blocked by strategy gates**
   - **Blocked by allocation**
   - **Other blockers**
   - **Entries** (define as a specific lifecycle event; do not conflate with order attempts, accepted orders, or fills)
4. Add an **Entry / Exit** switch. Exit flow should use open positions / exit evaluations / exit blockers / positions closed, not entry terminology.
5. Each node shows a count and, when its denominator is valid and from the same population/window, a percentage. Show `—` only for a truly unavailable metric; do not make an all-unknown row or global “not enough information” state.
6. Put concise source/cap caveats beside the affected count or below the flow. Do not call unmatched broad-scan events “missing gate results” unless the source contract establishes they should have a gate record.
7. Blocker nodes are actionable buttons. Non-blocker stage nodes may open their appropriate records if supported.

### Count semantics (must be resolved in implementation before displaying a linked flow)

- Establish the source and identity for each stage. Counts displayed as one flow must refer to compatible time windows, strategy scopes, and lifecycle populations.
- Determine whether blocker categories are **exclusive first-blocking outcomes** or can overlap. Only use the word “blocked” as a reconciled flow partition if the data supports exclusive outcomes. If multiple gates can fail for one evaluation, show gate failure counts as overlapping diagnostics, separate from the exclusive outcome flow; do not add them together.
- Ensure the conservation relationship is explicit and testable for a true partition: `evaluations = exclusive blocker outcomes + entries + other terminal outcomes` (include deferred/skipped/cancelled where applicable).
- Do not infer causal transitions from side-by-side source populations. If the existing APIs provide only independent counts, show those as separate metrics rather than connected arrows.
- Distinguish strategy-gate failures, allocation/risk rejections, order attempts, accepted orders, fills, and opened positions. Pick the exact event represented by “Entries” from existing contract and label it accordingly.
- Never aggregate across incompatible strategy identities or duplicate events. Preserve exact strategy population context.

### Inspect drawer

- Fixed right-side overlay with dim backdrop; close button, backdrop click, and Escape close it.
- Opening a blocker carries blocker category, current time window, and strategy scope into the drawer.
- Default tab is **Blocked decisions**. Keep the top compact: selected blocker label, count/rate, and matching-record count.
- Filters: strategy, currency pair/symbol, reason, outcome. Filters update the table and matching count; clearing filters restores the selected blocker scope.
- Decision table should show human-usable fields only: time, strategy, currency pair, gate/rejection label, outcome, plain-language reason, and a `Why?` action. Do not show raw event/decision IDs in the primary table.
- Selecting `Why?` expands/selects a focused explanation: gate name in friendly wording, what it checks, observed value/condition when available, expected condition/threshold when available, and why it passed/blocked. If these values are not in current records, show only the known reason; do not invent thresholds.
- Secondary tabs: **Entry & exit gates** (strategy gate map/configuration) and **Why blocked** (reason aggregation). Keep these views hidden until selected.
- Gate map must be sourced from authoritative strategy configuration/metadata, not a hand-maintained UI list. Separate entry gates and exit gates, preserve order if available, and explain each in plain language. If no authoritative map is exposed, link to existing strategy detail and create a backend contract task rather than fabricating a list.
- Retain a link to the existing recorded decision explorer with current filters carried forward.

## Data/model investigation and likely ownership

Primary current implementation candidates:

- [AutoTraderDiagnostics.tsx](../../src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.tsx): `PersistedAutoTraderFunnelContent` around line 1230; funnel rendering also appears around lines 3651 and 4293; recorded gate evidence messaging around lines 4609–4629; further gate detail around line 5379.
- [AutoTraderDiagnosticsModel.ts](../../src/typescript/workspace/apps/react-app/src/models/AutoTraderDiagnosticsModel.ts): `DecisionFunnelViewState`, `DecisionGateEvidenceRecord`, recorded-gate filtering, and persisted funnel types/selectors.
- [AutoTraderDiagnostics.test.ts](../../src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.test.ts) and [AutoTraderDiagnosticsModel.test.ts](../../src/typescript/workspace/apps/react-app/src/models/AutoTraderDiagnosticsModel.test.ts): extend existing interaction/model coverage.

Before editing, inspect the relevant symbols and direct tests. Verify which API response currently supplies: event/evaluation populations; canonical gate records and identity; allocation outcomes; order/position lifecycle counts; reason text; strategy and symbol identity; strategy entry/exit gate configuration. The HTML mockup contains illustrative values and reason labels only; none are requirements for production data.

## Implementation sequence

1. **Contract map:** Write a short source-to-UI map for each count, blocker reason, filter key, and strategy gate definition. Mark available, derivable without assumptions, or unavailable. Resolve exclusive-vs-overlapping blocker semantics.
2. **Model selectors:** Add pure selectors for compatible flow counts, blocker groups, rates, and filtered decision rows. Keep source completeness/cap metadata attached to the specific metric/group it affects. Avoid view-level joins and avoid inventing missing data.
3. **View composition:** Replace the current top-level funnel/chart clutter with the linked flow and Entry/Exit switch. Preserve established design tokens/components.
4. **Inspect drawer:** Implement accessible overlay lifecycle and blocker context; add filters, table, row explanation, gate-map and reason tabs. Carry filter state predictably when switching tabs.
5. **Regression and polish:** Verify responsive layout, keyboard Escape, backdrop and close behavior, filter clearing, and that legacy explorer links preserve scope.

## Acceptance criteria

- Main page shows a readable linked flow only when stage relationships are supported by the data contract; otherwise it labels independent counts accurately and never implies false conservation.
- Blocker counts and percentages use documented denominators and do not double-count overlapping failures as exclusive outcomes.
- Entry and Exit views use distinct, correctly labeled lifecycle events.
- Clicking each blocker opens the right drawer scoped to that blocker and displays matching decisions.
- Strategy, symbol/pair, reason, and outcome filters work together; matching count updates; clearing filters returns to the blocker’s original scope.
- Decision rows avoid raw identifiers and expose a clear plain-language reason; `Why?` shows only evidence available for that record.
- Entry and exit gate maps come from authoritative strategy metadata/configuration, or the UI links to existing strategy detail and the missing contract is tracked separately.
- Missing/capped data is explained locally without a page-level “unknown” state and without presenting missing as zero.
- Drawer is keyboard-dismissible and usable at narrow viewport widths.
- Existing strategy population/time filters and full recorded decision explorer remain available.

## Validation

Run focused React model/view tests for the modified selectors and drawer interactions, then the project-required affected package checks. Inspect test output (not only exit code). Run `just diff-check` and confirm only planned files changed. Existing quick preparation report at `~/.cache/sbe-diagnostics/preparation_report-3aicrrta.json` reported `REVIEW_REQUIRED`, bundle verification failed, and several financial/learning evidence bundles stale; this is baseline repository evidence, not a result of this UI plan. Reassess relevant checks when implementation starts.

## Out of scope / do not do

- Do not claim the illustrative HTML values (50,000 / 40,000 / etc.) are production values.
- Do not infer a gate’s intended threshold or strategy exit rules from rejection samples.
- Do not equate gate pass with order acceptance, fill, or position opening.
- Do not remove legacy APIs or explorer routes as part of this UI-only slice.
- Do not alter trading behavior or operational controls.

## Implementation status (2026-12-31)

The first implementation slice is present in the React view and Read Service:

- The repeated Unknown funnel graphics were replaced with clearly separated recorded populations and recorded strategy/order blocker counts. Missing individual values render as `—`; the view does not claim the populations form a linked conversion funnel.
- Canonical gate aggregates and reason counts are keyed by strategy as well as stage/gate, including persisted snapshots. This prevents similarly named gates from different strategies being merged.
- Decision explorer filters now match strategy, gate, result, and reason against the same canonical gate evaluation. The blocker drawer filters by strategy, symbol, result, and reason, shows a human-readable decision table without raw IDs, supports pagination, backdrop close, Escape, and explicit close.
- Observed gates remain grouped by their recorded parent stage. This is not an authoritative configured Entry/Exit gate catalog.
- The Read Service snapshot now reports identity-backed counts for unique strategy signals, strategy evaluations, strategy-gate-blocked evaluations, execution-preflight blocks, positions opened, and positions closed. It only counts versioned canonical decision/trade identities. These are stage totals, not a reconciled cohort; blocker categories can overlap. When the source scan hits its cap, the UI labels these figures as lower bounds.
- The blocker drawer filters strategy, symbol, result, and reason together and displays matching decision rows without raw IDs. Gate results and reasons are queried from the same canonical gate record.

Still not implemented because the current source contracts do not establish the required identities, lifecycle transitions, or configured rule metadata:

- A linked market-data → strategy evaluation → exclusive blocker → entry flow, or a corresponding Exit flow.
- Exclusive allocation/other-blocker populations. Allocation status currently exists only as a runtime snapshot, not a persisted per-decision outcome suitable for historical funnel counts.
- The authoritative ordered Entry/Exit gate definitions/configuration for each strategy.
- Raw market-data event totals linked to the canonical strategy signal identities.

Do not fill these gaps with side-by-side independent counts, broad event totals, inferred first failures, or a hand-maintained gate map. Track contract discovery and implementation in Beads issue `sbe_ts-91z5`; the frontend must not imply those counts are linked until that API contract is proven and tested.
