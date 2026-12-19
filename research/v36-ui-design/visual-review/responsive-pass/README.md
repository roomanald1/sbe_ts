# V36 responsive visual review

Review captures are durable browser screenshots from the running React app. The normative references are the approved V36 design handoffs under `research/v36-ui-design/`; those screenshots are illustrative layouts, not authoritative runtime evidence. The original before/after review archives are preserved alongside those references.

## Capture set

- `single-1440x900/`: all five widgets, each at maximised 1440×900.
- `grid-1440x900/dashboard-grid.jpg`: the loaded multi-widget dashboard at 1440×900. Individual card crops are omitted because browser crop bounds were unreliable; the full grid screenshot is evidence for this configuration.
- `compact-400x286/`: each widget captured as a 400×286 card (three files report 401×286 due to browser/device-pixel rounding; CSS viewport was 400px).
- `drilldowns/`: Decision Funnel inspector Checks and Timeline, Learning Promotion, and Strategy History.

Scout captures were taken after the widget reported `Outcome rows updated` and Worker coverage complete (18/18), not during initial loading. Its empty outcomes result is preserved as an empty result, not turned into fabricated rows. No Controls & Safety operational action was invoked.

## Correction pass and observed behavior

- Compact cards keep main controls/status, tabs/filters and summary content within tile width; no primary horizontal overflow was observed. Data tables remain their own bounded/scrollable details regions.
- Compact headings and explanatory material are reduced. Learning Evidence/Promotion tabs now precede compact metrics and are both visible without first scrolling.
- Decision Funnel uses independent source population counts and explicitly says they are not conversion rates. Coverage/incomplete evidence remains distinguishable. Rejection reasons remain separate from the populations; selecting `Inspect` opens an individual record. The inspector's Checks and Timeline navigation now works in the persisted-funnel rendering path as well.
- Strategy Performance's Performance, Heatmap and History tabs remain usable at desktop, grid and compact widths. History has a truthful empty state.
- Controls & Safety keeps Disable AutoTrader and Pause new entries visible with separate meanings and existing safeguards; only read-only inspection was performed.

## Comparison with approved V36 handoff / remaining differences

This pass corrects compact fit and the Decision inspector interaction, but is **not a claim of visual acceptance**. The handoff mockups are richer, spacious full-dashboard compositions; the data-backed widgets retain the implemented V36 information architecture and terminal/monospace styling. Specifically, the approved Controls mockup's separate readiness/boundary composition, Strategy mockup's catalogue/trade-detail composition, Learning mockup's broad progress/master-control composition, and Scout mockup's candidate-funnel composition are not present as separate views here. Those compositions cannot be recreated faithfully without changing the agreed widget scope or inventing data beyond the current UI Read Service and operational APIs. Decision rejection reason cards can be below the first 286px compact viewport; overview counts and filters fit, with reasons reachable by vertical scrolling. Detailed data/provenance remains secondary. The full grid also leaves unused space where the saved dashboard tile arrangement does not fill the viewport.

These remaining differences should be reviewed against the handoff before visual acceptance. No backend migrations, telemetry changes, route cleanup, contract changes, or operational mutations were part of this correction pass.

## Validation

- Focused widget/model tests: 96 passed, 0 failed.
- Production build: passed (`tsc -b && vite build`); Vite reported the existing >500 kB main chunk advisory.
- `just diff-check`: passed (`git diff --check`).
