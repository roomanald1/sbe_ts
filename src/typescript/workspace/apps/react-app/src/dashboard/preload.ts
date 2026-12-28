import type { DashboardWidgetType } from './widget_catalog';
import {
  DASHBOARD_SCREEN_DEFINITIONS,
  type DashboardScreenTheme,
} from './screen_visual_theme';
import { uiReadRpc } from '../ui_read_api';

/** Import route modules without mounting their models or opening live streams. */
export function preloadDashboardWidget(
  type: DashboardWidgetType,
): Promise<void> {
  switch (type) {
    case 'portfolio-reconciliation':
      return import('../views/PortfolioReconciliationWidget').then(
        () => undefined,
      );
    case 'orders-positions':
      return import('../views/OrdersPositionsWidget').then(() => undefined);
    case 'auto-trader':
      return import('../views/AutoTrader').then(() => undefined);
    case 'auto-trader-diagnostics':
      return import('../views/AutoTraderDiagnostics').then(() => undefined);
    case 'capital-allocation':
      return import('../views/CapitalAllocationWidget').then(() => undefined);
    case 'learning-evidence':
      return import('../views/LearningEvidenceWidget').then(() => undefined);
    case 'auto-trader-strategy-performance':
      return import('../views/AutoTraderStrategyPerformanceWidget').then(
        () => undefined,
      );
    case 'auto-trader-excursions':
      return import('../views/AutoTraderExcursionsWidget').then(
        () => undefined,
      );
    case 'auto-trader-execution-check':
      return import('../views/AutoTraderExecutionCheck').then(() => undefined);
    case 'auto-trader-scout-positions':
      return import('../views/ScoutOutcomesWidget').then(() => undefined);
    case 'news':
      return import('../views/NewsTicker').then(() => undefined);
    case 'candlestick-chart':
      return import('../views/CandlestickChartWidget').then(() => undefined);
    default:
      return Promise.resolve();
  }
}

let dataPrefetchQueue = Promise.resolve();

function prefetchScreenData(theme: DashboardScreenTheme) {
  const path =
    theme === 'overview' || theme === 'portfolio'
      ? '/position-management/portfolio-risk-metrics'
      : theme === 'strategies'
        ? '/strategy-catalogue'
        : theme === 'decisions'
          ? '/autotrader/funnel?window=24h'
          : theme === 'learning'
            ? '/autotrader/learning-summary'
            : undefined;
  if (!path) return;
  // Hover/focus indicates likely navigation. Serialize these few small reads
  // and let uiReadRpc deduplicate them against the mounted screen's request.
  dataPrefetchQueue = dataPrefetchQueue
    .then(async () => {
      const response = await uiReadRpc(path);
      await response.body?.cancel();
    })
    .catch(() => undefined);
}

export function preloadDashboardScreen(
  theme: DashboardScreenTheme,
  options: { includeData?: boolean } = {},
) {
  const screen = DASHBOARD_SCREEN_DEFINITIONS.find(
    (item) => item.theme === theme,
  );
  if (!screen) return Promise.resolve();
  const code = Promise.all(screen.widgets.map(preloadDashboardWidget)).then(
    () => undefined,
  );
  if (options.includeData) prefetchScreenData(theme);
  return code;
}
