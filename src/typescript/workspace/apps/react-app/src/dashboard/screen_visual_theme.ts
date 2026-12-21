import type { DashboardWidgetType } from './widget_catalog';

export type DashboardScreenTheme =
  | 'overview'
  | 'decisions'
  | 'market'
  | 'strategies'
  | 'portfolio'
  | 'history'
  | 'learning'
  | 'scouts';

export const DASHBOARD_SCREEN_DEFINITIONS: {
  theme: DashboardScreenTheme;
  label: string;
  primaryWidgetType: DashboardWidgetType;
}[] = [
  {
    theme: 'overview',
    label: 'Overview',
    primaryWidgetType: 'portfolio-reconciliation',
  },
  {
    theme: 'decisions',
    label: 'Decision Funnel',
    primaryWidgetType: 'auto-trader-diagnostics',
  },
  {
    theme: 'market',
    label: 'Market & Insights',
    primaryWidgetType: 'candlestick-chart',
  },
  {
    theme: 'strategies',
    label: 'Strategies & QEPR',
    primaryWidgetType: 'auto-trader-strategy-performance',
  },
  {
    theme: 'portfolio',
    label: 'Trading & Portfolio',
    primaryWidgetType: 'orders-positions',
  },
  {
    theme: 'history',
    label: 'Trade History',
    primaryWidgetType: 'auto-trader-excursions',
  },
  {
    theme: 'learning',
    label: 'Learning',
    primaryWidgetType: 'learning-evidence',
  },
  {
    theme: 'scouts',
    label: 'Scouts',
    primaryWidgetType: 'auto-trader-scout-positions',
  },
];

const THEME_BY_WIDGET: Partial<
  Record<DashboardWidgetType, DashboardScreenTheme>
> = {
  account: 'overview',
  pnl: 'overview',
  'portfolio-reconciliation': 'overview',
  'auto-trader-diagnostics': 'decisions',
  news: 'market',
  'candlestick-chart': 'market',
  'auto-trader-strategy-performance': 'strategies',
  'walk-forward': 'strategies',
  positions: 'portfolio',
  fills: 'portfolio',
  risk: 'portfolio',
  hedging: 'portfolio',
  'capital-allocation': 'portfolio',
  'orders-positions': 'portfolio',
  'dated-carry': 'portfolio',
  'auto-trader': 'portfolio',
  'auto-trader-excursions': 'history',
  'auto-trader-completed-positions': 'history',
  'execution-fees': 'history',
  'learning-evidence': 'learning',
  'auto-trader-learning-decisions': 'learning',
  'auto-trader-learning-realized': 'learning',
  'auto-trader-learning-scouts': 'learning',
  'learning-scout-activity': 'learning',
  'auto-trader-scout-positions': 'scouts',
  'auto-trader-scout-replay': 'scouts',
  'auto-trader-outcomes': 'decisions',
  'close-insights': 'market',
};

/** Map existing data-backed widgets to the closest approved screen palette. */
export function getDashboardScreenTheme(
  type: DashboardWidgetType,
): DashboardScreenTheme {
  return THEME_BY_WIDGET[type] ?? 'overview';
}
