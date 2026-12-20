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

This was the earlier responsive pass, before the current approved-composition implementation. Its statement that the Controls readiness, Strategy catalogue/detail, Learning promotion-progress and Scout candidate-funnel compositions were absent is superseded by the current-build review below. No backend migrations, telemetry changes, route cleanup, contract changes, or operational mutations were part of this correction pass.

## Validation

- Focused widget/model tests: 96 passed, 0 failed.
- Production build: passed (`tsc -b && vite build`); Vite reported the existing >500 kB main chunk advisory.
- `just diff-check`: passed (`git diff --check`).

## Last Cycle follow-up (2026-12-19)

- `Last Cycle` is now a distinct AutoTrader selection and never aliases Scout `Latest` or a rolling 1h/24h query. The UI Read Service has no persisted completed-cycle boundary record, so the view reports unknown cycle-scoped values inside the same five-card and rejection-overview structure. The desktop capture is `single-1440x900/decision-funnel-last-cycle.jpg`; the 400×286 base widget capture is `compact-400x286/decision-funnel.jpg`.
- In the live browser, switching 1h → Last Cycle → 1h/24h retained the Decision Funnel widget and its primary overview structure; 1h and 24h loaded distinct current counts. No console errors were observed during that sequence.
- **Navigation correction (2026-12-20):** the decisions dialog is now owned beside the range-specific funnel branch, so Last Cycle no longer unmounts it. Rolling-range refreshes show loading/empty data instead of stale rows; the selected record is restored only when the new range returns its stable audit ID. Last Cycle masks the prior selection and shows zero rows plus an explicit cycle-boundary unavailable explanation, while preserving filter/tab/navigation state for return. The dialog now sizes within its viewport, including the 400×286 compact target; detailed tables remain independently scrollable.
- Live browser checks: 1h → 24h → 1h preserved the selected record and Timeline inspector; 24h → Last Cycle → 24h kept the dialog open, showed the explicit unavailable state, then restored the same record and Timeline inspector. The DOGE-USDT filter survived range switches in list view. At 400px viewport, document width remained 400px with no page-level horizontal overflow. No operational action was invoked.
- Durable new captures: `single-1440x900/decision-funnel-navigation-restored.jpg` (desktop returned-records state) and `drilldowns/decision-funnel-last-cycle-dialog.jpg` (explicit cycle-unavailable state). The compact base widget screenshot is `compact-400x286/decision-funnel.jpg`. The compact Last Cycle dialog was live-verified at 400×286 with 360×246 dialog bounds, but this browser's screenshot operation reverted the CSS viewport before rasterizing; no compact-dialog screenshot is claimed. The review must still compare the full widget set against the approved handoff before acceptance.
- Focused AutoTrader model/view tests: 74 passed, 0 failed. Production build passed (`tsc -b && vite build`, existing >500 kB chunk advisory). `just diff-check` passed before the final compact dialog sizing adjustment and will be rerun. The broader dashboard is still **not visually accepted**; the approved Controls readiness, Strategy catalogue/detail, Learning promotion progress, and Scout candidate-funnel compositions remain outstanding/missing authoritative UI data as described above.

## User follow-up review (2026-12-20)

- Orders & Positions retains the shared metric-card, tab, table and empty-state treatment; the web container was rebuilt after discovering `vite preview` has no source bind mount. `http://localhost:5174/` returned HTTP 200 after recreating only the `web` service. Live visual review remains at the browser's normal 1024×768 viewport; this does not replace the requested 1440×900 and 400×286 acceptance review.
- Controls & Safety Settings now shows Trading strategies and Scout eligibility as collapsed, counted sections so the core controls and risk limits are visible before the long option lists. Expanding is read-only until a control is changed; no settings were saved. Parameters cards use larger spacing and typography. Existing safety buttons were visible and not invoked.
- Live Settings review found two Scout limits absent from the operational response (rendered by the model as `"undefined"`); they now display `Unavailable`, are disabled, and no longer generate invalid numeric-input warnings. The Promotion Approval control is a full-width, aligned row rather than a wrapped label beside its select. Durable current modal captures are `drilldowns/controls-settings-live-1024x768.jpg` and `drilldowns/controls-parameters-live-1024x768.jpg`.
- The live Decision Funnel Read Service response for both rolling windows reaches `sourceRecordLimitReached=true` at the service's 250,000-event cap. Consequently 1h and 24h may show the same returned newest-event sample (including equal opportunity/decision counts); these are lower bounds, not complete totals. The UI discloses that older matching events can be omitted. No SQL or aggregation redesign was undertaken.
- Rejection reasons are grouped by strategy over the audit records returned for the selected rolling window, and show the latest stored UTC event timestamp per reason/strategy. The separate rejection-audit request is capped at 1,000 returned records; reason counts are explicitly sample counts at that cap, not complete totals. Its rows do not contain cycle IDs and the service does not supply authoritative completed-cycle boundaries, so per-cycle reasons, counts, and conversion rates remain unavailable rather than inferred. Last Cycle remains in the same overview structure with unknown cycle-specific values.
- Strategy rejection share is shown only when the evaluated-decision denominator and source window are complete. Order-stage conversion rates remain unavailable because persisted order populations are not linked as a shared cohort.
- After the refreshed production UI container was started, a live 24h → Last Cycle → 24h decision-inspector sequence kept the dialog open, showed the cycle-unavailable state, restored a valid recent BNB-USDT inspector on Timeline, and retained the `BNB` filter when returning to the list. The earlier live 1h range was separately observed with 5,876 opportunities and 34,848 decisions at the source cap; a later 24h response showed 5,894 and 34,858. Values move with the bounded newest-event sample and should not be interpreted as complete window totals.
- Focused tests: 110 passed, 0 failed. Production build passed (`tsc -b && vite build`; existing large-chunk advisory remains). `just diff-check` is being rerun for this update.
- Remaining visual acceptance limitation: the integrated browser's viewport emulation did not actually change its CSS viewport in the prior checks, so current edits have not been visually accepted at all three requested viewport configurations. Existing durable captures remain under `single-1440x900/`, `grid-1440x900/`, `compact-400x286/`, and `drilldowns/`; the V36 review remains open until the live three-size comparison is reliable.

## Responsive acceptance recheck (2026-12-20, current web image)

The earlier integrated-browser viewport limitation is superseded for this evidence set. Captures below were made in headless Chromium through CDP with explicit device metrics; in the same browser session, immediately before each screenshot, `window.innerWidth`, `window.innerHeight`, `document.documentElement.clientWidth`, and `document.documentElement.clientHeight` all matched the requested CSS viewport:

| Target | Measured innerWidth × innerHeight | Measured document clientWidth × clientHeight |
|---|---:|---:|
| Desktop | 1440 × 900 | 1440 × 900 |
| Reference | 1024 × 768 | 1024 × 768 |
| Compact | 400 × 286 | 400 × 286 |

Fresh current-build evidence is under `final-current-build/`:

- Dashboard grid: `desktop-1440x900-dashboard-grid.png`, `reference-1024x768-dashboard-grid.png`, `compact-400x286-dashboard-grid.png`.
- Orders & Positions: `desktop-1440x900-orders-positions.png`, `reference-1024x768-orders-positions.png`, `compact-400x286-orders-positions.png`.
- Controls & Safety, Strategy Performance, Decision Funnel, Learning, and Scout: each has `desktop-1440x900-*`, `reference-1024x768-*`, and `compact-400x286-*` screenshots.
- Settings/Parameters: `compact-400x286-controls-settings.png`, `compact-400x286-controls-parameters.png`, `reference-1024x768-controls-settings.png`, and `reference-1024x768-controls-parameters.png`.
- Decision states: `desktop-1440x900-decisions-dialog.png`, `desktop-1440x900-inspector-timeline.png`, `compact-400x286-inspector-timeline.png`, `desktop-1440x900-decision-last-cycle.png`, and `compact-400x286-decision-last-cycle.png`.

Specific visual defects corrected for these captures: compact dashboard toolbar/layout controls were condensed and widget navigation labels wrap instead of truncating; compact Settings no longer has a horizontal dialog scrollbar; Orders & Positions now has its own single-widget title/subtitle while remaining hidden in grid mode to avoid duplicate headings. The Settings, Parameters, and Orders screenshots were inspected after these changes. Compact screenshots correctly demonstrate the real first viewport, not a cropped card: global navigation consumes substantial vertical space, so lower widget controls/reasons require vertical scrolling. No primary page-level horizontal overflow was observed; detailed data tables can scroll within their own containers. This is still a compact-density limitation, not proof that every widget action is visible without scrolling.

The Decision Funnel inspector/range preservation was rechecked live at desktop and compact widths: 1h → 24h → 1h and 24h → Last Cycle → 24h retain the open dialog, selected inspector tab and valid selection; Last Cycle reports cycle-scoped decisions/reasons unavailable without persisted boundaries. Rolling ranges refresh to their own bounded samples. The 1,000-row rejection sample and 250,000-event source cap remain disclosed as sample/lower-bound evidence; conversion rates remain unavailable absent complete linked cohorts. No trading, safety, settings, or layout-save mutation was invoked.

Current runtime verification: Docker service `sbe-system-web-1` is Up with `0.0.0.0:5174->5173/tcp`; a fresh request to `http://localhost:5174/` returned HTTP 200. Focused widget/model tests after the last UI code change: 70 passed, 0 failed. Production build passed (`tsc -b && vite build`, existing large-chunk advisory). `just diff-check` passed after the evidence update.

**Acceptance remains open.** The approved structural compositions are now implemented in the current React views and reviewed against their handoffs. Data-dependent mockup content is deliberately unavailable when the live source is incomplete or returns HTTP 503: no Controls aggregate readiness is invented, Strategy P&L/win rate remain unavailable without validated closed-trade evidence, Learning request/approval/activation events remain unavailable without versioned lifecycle records, Scout candidate stages/rejection categories remain unavailable without authoritative identities and stage data, and Decision Funnel records remain disabled while the persisted source returns 503. In compact mode, primary content is reachable with vertical scrolling; tables retain local scrolling. The compact Orders summary needed one additional correction after screenshot review; the current capture set below supersedes the earlier images. The task is still not visually accepted because the current runtime cannot produce the decision-list/inspector state and authoritative data-dependent fidelity cannot be demonstrated while those APIs are unavailable.

## Approved composition implementation and final responsive review (2026-12-20)

The current React build implements the approved structural compositions using existing UI Read Service and operational API data. Illustrative mockup values were not copied into live UI. The latest source screenshots are in `final-current-build/`; `viewport-manifest.json` records the actual `innerWidth`, `innerHeight`, document client dimensions and scroll dimensions immediately before every capture. Desktop and 1024 grid screenshots were recaptured after a 5-second settle interval; individual Scout screenshots waited 3.5 seconds and show the completed unavailable/error result rather than a loading placeholder.

| Approved reference | Implemented composition in current build | Data-backed difference / current limitation |
|---|---|---|
| `V36_Dashboard_Widgets_Final_Design.zip` → `autotrader_overview.png` | Controls & Safety now separates overall readiness, existing controls/actions and operational boundaries/safety. | Aggregate readiness is explicitly unavailable because no API supplies it. Readiness facts reflect the existing controls/audit sources. Safety actions remain protected and were not invoked. |
| Same handoff → `strategy_catalogue.png`, `strategy_detail.png`, `strategy_trades.png` | Strategy catalogue has discovery filters and readable rows; separate detail and trade-history navigation preserve selected strategy context. | Runtime reports configured identities and returned audit rows, but no complete validated closed-trade population. Reconciled P&L and validated win rate stay unavailable; zero returned rows are not called complete history. |
| `V36_Decision_Funnel_Design_Handoff.zip` → `overview.png`, `rejections.png`, `inspector_checks.png`, `inspector_timeline.png` | Funnel retains one overview for 1h/24h/Last Cycle, independent populations, rejection breakdown, drill-down and persistent list/inspector state. Last Cycle is unavailable without persisted boundaries; no cross-population ratios are inferred. | At this current capture, persisted Decision Funnel reads return HTTP 503, so View Decisions is disabled and current-build list/inspector screenshots cannot be produced. Regression tests cover dialog/range/filter/inspector transitions; current runtime state is recorded in the manifest. Rejection reasons remain sample-scoped and timestamped when the API returns them. |
| Final handoff → `learning_profiles.png` / progress and control views | Learning has a distinct Observation → Evaluation → Promotion request → Approval → Activation lifecycle view and accessible Evidence/Promotion tabs. | Existing contracts expose settings/coverage but not versioned request, per-profile approval or activation events. Those stages are explicitly unavailable; current summary endpoint also returned HTTP 503 during capture. |
| Final handoff → `scout_funnel.png`, `scout_rejections.png`, `scout_candidate.png` | Scout now presents candidate journey stages, outcome row scope and separate rejection/inspection navigation while preserving filters and pagination. | Candidate identities, linked cohorts, stage gate counts and rejection categories/rules are not supplied by authoritative contracts. They render unavailable rather than invented. The settled live response was an unavailable outcome result, not a loading state. |
| Existing accepted Orders & Positions review | Shared card, table, tab and empty-state styling remains; metric summaries reflow to two columns in narrow widget containers. | At 400px, all summary cards are available by vertical scrolling; none are clipped horizontally. Tables retain only their own bounded horizontal scrolling. |

Compact navigation now uses a keyboard-accessible widget selector in single-widget mode, keeps the active widget selected, and reduces the header/workspace controls to one compact row plus an expandable Layout disclosure. Multi-widget grid mode stacks full-width widgets at 400×286 rather than squeezing a two-column arrangement. The compact CSS override is visual only: saved widget geometry/layout data is not rewritten. Desktop grid retains resize/save controls and uses two columns across the available workspace.

Fresh final screenshot evidence (1440×900, 1024×768 and 400×286 for each listed area):

- Grid: `final-current-build/desktop-1440x900-dashboard-grid.png`, `reference-1024x768-dashboard-grid.png`, `compact-400x286-dashboard-grid.png`.
- Orders & Positions: `desktop-1440x900-orders-positions.png`, `reference-1024x768-orders-positions.png`, `compact-400x286-orders-positions.png`.
- Controls & Safety: `desktop-1440x900-controls.png`, `reference-1024x768-controls.png`, `compact-400x286-controls.png`.
- Strategy: `desktop-1440x900-strategy.png`, `reference-1024x768-strategy.png`, `compact-400x286-strategy.png`; detail captures use the same prefixes with `strategy-detail`; selected strategy history is captured as `desktop-1440x900-strategy-history.png`, `reference-1024x768-strategy-history.png`, and `compact-400x286-strategy-history.png`.
- Decision Funnel: `desktop-1440x900-decision-funnel.png`, `reference-1024x768-decision-funnel.png`, `compact-400x286-decision-funnel.png`; Last Cycle unavailable uses `decision-last-cycle`.
- Learning: `desktop-1440x900-learning.png`, `reference-1024x768-learning.png`, `compact-400x286-learning.png`; promotion uses `learning-promotion`.
- Scout: `desktop-1440x900-scout.png`, `reference-1024x768-scout.png`, `compact-400x286-scout.png`.
- Controls dialogs: `desktop-1440x900-controls-settings.png`, `desktop-1440x900-controls-parameters.png`, with matching `reference-1024x768` and `compact-400x286` captures.

Viewport evidence: desktop 1440×900 / client 1440×900; reference 1024×768 / client 1024×768; compact 400×286 / client 400×286. Chromium CDP hid host-native scrollbar chrome during the final raster captures so scrollbars could not shrink the measured client box; it did not alter widget layout or scroll extents. `scrollWidth` equals viewport width in all captures, so there is no page-level horizontal overflow. Compact widget content and dialogs use vertical/local scrolling where needed.

Visual defects corrected after inspecting the actual current-build screenshots: readiness status words no longer break into fragments in desktop grid tiles (the readiness composition now reflows at component width); Orders summary cards use two columns at narrow widget widths instead of clipping the third and later cards; compact navigation and layout controls use a single-row footprint; compact grid uses full-width stacked widgets without altering stored layout data. No operational control, settings save, safety action, trading action, or Learning promotion was invoked.

Final focused checks after the last CSS change: Controls + Orders tests **37 passed, 0 failed**; the complete React suite on the preceding UI state passed **344/344**, with the final later CSS-only changes revalidated by the focused suite. Production `tsc -b && vite build` passed (Vite retains its existing >500 kB main-chunk advisory). `just diff-check` passed. Docker `sbe-system-web-1` was rebuilt and is up on `0.0.0.0:5174->5173`; a fresh `http://localhost:5174/` request returned HTTP 200. UI Read Service is healthy at the container level, but current Decision, Learning and Scout reads returned HTTP 503 in the browser. No UI availability claim is based only on build output.

**V36 remains in progress and is not visually accepted.** Live range switching 1h → 24h → Last Cycle → 1h kept one overview/population-region structure in place and selected the new label each time. Last Cycle showed the explicit no-boundaries unavailable copy. View Decisions remained disabled for the two rolling ranges because the persisted source returned HTTP 503, so the approved data-rich Decision list/inspector state could not be captured from this runtime. The current contract also lacks several data cohorts/lifecycle records shown in the mockups, so their display remains explicitly unavailable. Recheck these APIs and capture the missing populated Decision inspector state before closing the Beads task; do not infer missing values or mark the unavailable states complete.


## Read Service 503 correction and live verification (2026-12-20)

**Root cause:** all reporting handlers shared a six-permit Read Service semaphore and used immediate `try_acquire_owned()` admission. During normal dashboard fan-out, requests arriving while those permits were occupied were rejected by the Read Service before endpoint-specific database queries, with HTTP 503 `{"reason":"read_capacity_exhausted","status":"unavailable"}`. Container `/health` remained 200 and therefore did not establish data-read availability. No upstream reporting service was involved; these paths read mounted local SQLite sources. The web proxy passed the Read Service response through. There was no request correlation ID/header and no request-level web/proxy or Read Service log record; container logs in the observed interval contained no request diagnostics.

**Fix:** `src/rust/ui_read_service/src/main.rs` now waits asynchronously for a shared read slot for up to 10 seconds. Expiry is explicit and retryable (`read_capacity_wait_timed_out`); semaphore closure is reported distinctly. It does not write or manufacture source records. The existing endpoint-specific 3-second SQLite query bounds remain. In a deliberately duplicated 12-request burst, 10 requests returned 200 and two funnel queries hit the existing query-progress deadline (`read_failed` / `interrupted`); after that burst, sequential funnel reads returned 200. A dashboard-shaped burst of seven unique requests to the distinct routes below returned 200 for all seven. Thus this fix resolves immediate capacity rejection under expected fan-out; it does not claim unlimited concurrent-query capacity.

| Route (exact request) | Before restart/fix | Fresh current result | Meaning
|---|---:|---:|---|
| `/api/ui/v1/autotrader/funnel?window=1h` | 503 `read_capacity_exhausted` | 200, `sourceStatus=available` | Persisted funnel, lower-bound coverage retained at event cap.
| `/api/ui/v1/autotrader/audit?limit=1000` | 503 `read_capacity_exhausted` | 200, persisted audit items | 1,000-row sample remains disclosed as capped.
| `/api/ui/v1/autotrader/learning-summary` | 503 `read_capacity_exhausted` | 200, `status=empty`, `summaries=[]` | Legitimate empty summary, not a fabricated profile.
| `/api/ui/v1/learning/evidence-gains?limit=25` | 503 `read_capacity_exhausted` | 200, persisted evidence response | Existing cursor/page contract preserved.
| `/api/ui/v1/scout/decision-funnel?window=7d&group_by=strategy&detail_source=planner_candidates&page=0&page_size=25` | 503 `read_capacity_exhausted` | 200, `groups=[]`, detail source complete with 0 records | Legitimate empty candidate detail; no candidates fabricated.
| `/api/ui/v1/scout/outcomes?page=0&page_size=50&source=live&status=all&learning_symbol=all&sort_by=openedAt&sort_direction=desc` | 503 `read_capacity_exhausted` | 200, coverage complete 18/18, no outcome rows | Legitimate empty outcomes result.

A working reporting comparison, `/api/ui/v1/position-management/execution-paths?limit=10`, also returned 503 under the original exhausted semaphore and 200 after recovery; this confirms the original failure occurred before route-specific source handling. `sbe-system-ui-read-service-1` is healthy and bound at `0.0.0.0:11011->3011/tcp`; `sbe-system-web-1` serves `http://localhost:5174/`. Both container health and fresh HTTP reporting calls were checked.

**Live UI:** the current browser loaded Decision Funnel with persisted 1h rows and rejection reasons. `View decisions` opened the real list (1,000 capped returned records, 50 shown per page); a persisted TRX-USDT/live-order-book record opened the inspector with stored UTC timestamp and Timeline navigation. Transitions 1h → 24h → 1h and 1h → Last Cycle → 1h retained the dialog (one dialog remained mounted); Last Cycle showed cycle-scoped decisions/reasons unavailable because persisted completed-cycle boundaries/identity mapping are absent. Returning to a rolling window refreshed its list and preserved the dialog context. Live rolling funnel values vary as new records arrive and remain lower bounds because the service source-record cap is reached; no completeness or conversion ratio was inferred.

Fresh screenshots captured from the current running UI after the service fix (the metrics were read from the actual CSS viewport immediately before each capture):

- `final-current-build/desktop-1440x900-decision-live-inspector.png` — populated inspector, 1440×900.
- `final-current-build/compact-400x286-decision-live-inspector.png` — populated inspector, 400×286.
- `final-current-build/reference-1024x768-decision-last-cycle-dialog-live.png` — open dialog, explicit Last Cycle unavailable, 1024×768.
- `final-current-build/compact-400x286-decision-live-dialog.png` — compact open list/dialog capture.

Learning and Scout routes return healthy 200 responses and UI evidence remains explicitly empty/unavailable where the contracts do not provide lifecycle or candidate stage data. No promotion, settings, safety or trading action was invoked.

Focused Read Service tests: **20 passed, 0 failed** (including slot-wait and bounded-timeout tests). React production build had already passed for the current UI source; only Rust Read Service and this evidence record changed in this correction slice. `just diff-check` passed after the fix. The parent V36 acceptance remains **open**: genuine Learning/Scout lifecycle/stage contract limitations remain, and duplicated above-dashboard concurrency can still reach the existing SQLite query deadline.
