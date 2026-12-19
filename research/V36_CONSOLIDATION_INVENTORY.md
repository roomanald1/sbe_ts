# V36 Consolidation Inventory — 2026-12-19

## Safety snapshots

The original checkouts are preserved unchanged by these refs:

- Local master working tree: `refs/snapshots/master-dirty-2026-12-19` (`e3fefe545c3127bc6b979f0c0ecfe2431ca5a904`).
- UI Read Service worktree working tree: `refs/snapshots/ui-read-dirty-2026-12-19` (`0690cf0e48b66f07a1d58577b324e7052c5aff1b`).

Both snapshots include staged, unstaged, and untracked files. The service-worktree snapshot also preserves a generated-only `scripts/api/discovered_routes.json` refresh; that file was intentionally excluded from the integration because its line-number churn was caused by invoking route discovery, not an implementation change.

## Local master changes — widget/dashboard and market-feature work

Dashboard/catalog/UI files (single-widget dashboard navigation, Add Widget grouping, diagnostics, controls, strategy performance, Learning evidence, and styles):

- `src/typescript/workspace/apps/react-app/src/dashboard/widget_catalog.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderDiagnosticsModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderDiagnosticsModel.test.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderModel.test.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderPageModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderStrategyPerformanceModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderStrategyPerformanceModel.test.ts`
- `src/typescript/workspace/apps/react-app/src/models/LearningEvidenceWidgetModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/LearningEvidenceWidgetModel.test.ts`
- `src/typescript/workspace/apps/react-app/src/views/AutoTrader.tsx`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderControls.test.ts`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.tsx`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.test.ts`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderDialogs.tsx`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderStrategyPerformanceWidget.tsx`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderStrategyPerformanceWidget.test.tsx`
- `src/typescript/workspace/apps/react-app/src/views/DashboardToolbar.tsx`
- `src/typescript/workspace/apps/react-app/src/views/FeedControls.tsx`
- `src/typescript/workspace/apps/react-app/src/views/LearningEvidenceWidget.tsx`
- `src/typescript/workspace/apps/react-app/src/views/LearningEvidenceWidget.test.ts`
- `src/typescript/workspace/apps/react-app/src/styles/autotrader.css`
- `src/typescript/workspace/apps/react-app/src/styles/navigation_panels.css`
- `src/typescript/workspace/apps/react-app/src/styles/strategy_performance_drilldown.css` (new)
- `src/typescript/workspace/packages/ui-platform/src/styles/operator_dashboard.css`
- `src/typescript/workspace/packages/ui-platform/src/styles/theme.css`
- `plan.md`, `research/V36_BASELINE.md`, `research/V36_WAVE1_CONTRACTS.md`, `research/V36_WP0_FEASIBILITY.md` (new planning/evidence files)

Disjoint market-feature/persistence work:

- `src/rust/feed_handlers/src/binance_daily_candles.rs`
- `src/rust/insights/src/feeds/daily_strategy_signals.rs`
- `src/rust/insights/src/feeds/external_market_feed.rs`
- `src/rust/insights/src/lib.rs`
- `src/rust/insights/src/market_feature_cache.rs` (new)
- `src/rust/insights/src/market_feature_contract.rs` (new)
- `src/rust/insights/src/network/feed_handlers_candles.rs`
- `src/rust/insights/src/signal_engine/engine/signal_contracts.rs`
- `src/rust/insights/src/signal_engine/store/signal_record_codec.rs`
- `src/rust/insights/src/signal_engine/store/signal_store_record_writes.rs`

## UI Read Service worktree changes — reporting and route ownership

- `src/rust/auto_trader/Cargo.toml`
- `src/rust/auto_trader/src/auto_trader/api/http_routes.rs`
- `src/rust/auto_trader/src/auto_trader/persistence.rs`
- `src/rust/auto_trader/src/browser_rsocket.rs`
- `src/rust/auto_trader/src/service_rpc.rs`
- `src/rust/learning/Cargo.toml`
- `src/rust/learning/src/lib.rs`
- `src/rust/learning/src/scout_coordinator.rs`
- `src/rust/strategy/Cargo.toml`
- `src/rust/strategy/src/lib.rs`
- `src/rust/strategy/src/scout_worker.rs`
- `src/rust/strategy/src/scouts/scout_handlers.rs`
- `src/rust/strategy/src/scouts/scout_report.rs`
- `src/rust/strategy/src/scouts/service.rs`
- `src/rust/ui_read_service/{Cargo.toml,Cargo.lock,README.md,src/main.rs}` (new service)
- `src/typescript/workspace/apps/react-app/src/agGridRuntime.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderDiagnosticsModel{,.test}.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderExecutionQualityModel{,.test}.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderLearningWidgetModel.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderOutcomesModel{,.test}.ts`
- `src/typescript/workspace/apps/react-app/src/models/AutoTraderScoutModel{,.test}.ts`
- `src/typescript/workspace/apps/react-app/src/models/LiveModels.test.ts`
- `src/typescript/workspace/apps/react-app/src/ui_read_api.ts` (new)
- `src/typescript/workspace/apps/react-app/src/ui_read_api.test.ts` (new)
- `src/typescript/workspace/apps/react-app/src/styles/autotrader.css`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.tsx`
- `src/typescript/workspace/apps/react-app/src/views/AutoTraderDiagnostics.test.ts`
- `src/typescript/workspace/apps/react-app/src/views/ScoutOutcomesWidget.tsx`
- `src/typescript/workspace/apps/react-app/src/views/ScoutOutcomesWidget.test.ts`
- `src/typescript/workspace/apps/react-app/vite.config.ts`
- `system/compose.yml`
- `research/V36_UI_READ_SERVICE_ROUTE_INVENTORY.md` (new)

## Deliberate overlap reconciliation

Only five paths overlapped: `AutoTraderDiagnosticsModel.ts`, its test, `AutoTraderDiagnostics.tsx`, its test, and `autotrader.css`. Git merged all five without textual conflicts. The integrated diagnostics model retains canonical UI Read Service fetches and unavailable/stale coverage semantics while keeping the master dashboard's diagnostics layout. The style changes coexist. The widget catalog, dashboard page/toolbar, and dedicated single-widget additions are unchanged from the master snapshot.

The Add Widget catalog test verifies that each renderable type is listed exactly once with a label. At this checkpoint the menu intentionally exposes renderer-backed widgets grouped under Markets, Portfolio, AutoTrader, Strategy, Decision Funnel, Learning, and Scout; catalog entries without active renderers are not advertised as usable widgets.

## Validation and remaining acceptance

- React tests: 344 passed, 0 failed.
- React production build: passed; existing >500 kB chunk advisory remains.
- UI Read Service Rust tests: 14 passed.
- Strategy Rust tests: 177 passed.
- Broad AutoTrader and Learning Rust suites retain environment/control-state-dependent failures; see handoff report. No Learning control was enabled to force tests green.
- Live UI Read Service paths through the running Vite app on port 5174 returned HTTP 200 with persisted audit, funnel, Scout, and Learning evidence data. Browser automation UI tools hung; no screenshot or full interactive browser acceptance was obtained.
- Route-consumer audit expansion and controlled hot-path latency measurements remain open. Trading services were not restarted.
