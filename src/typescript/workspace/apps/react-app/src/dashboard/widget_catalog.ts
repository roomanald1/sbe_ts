import type { WorkspaceLayoutConfig } from '@workspace/ui-platform';

export const DASHBOARD_WIDGET_TYPES = [
  'news',
  'candlestick-chart',
  'positions',
  'fills',
  'pnl',
  'account',
  'portfolio-reconciliation',
  'risk',
  'close-insights',
  'hedging',
  'auto-trader',
  'dated-carry',
  'capital-allocation',
  'orders-positions',
  'learning-evidence',
  'auto-trader-diagnostics',
  'auto-trader-learning-decisions',
  'auto-trader-learning-realized',
  'auto-trader-learning-scouts',
  'learning-scout-activity',
  'auto-trader-outcomes',
  'auto-trader-strategy-performance',
  'auto-trader-excursions',
  'auto-trader-execution-check',
  'auto-trader-completed-positions',
  'auto-trader-live-positions',
  'auto-trader-scout-positions',
  'auto-trader-scout-replay',
  'walk-forward',
  'execution-fees',
] as const;

export type DashboardWidgetType = (typeof DASHBOARD_WIDGET_TYPES)[number];

// Keep this list aligned with the concrete cases in DashboardWidgetContent.
// Legacy widget IDs remain loadable for saved layouts, but are not advertised
// by the Add Widget menu until they have a real renderer.
export const RENDERABLE_DASHBOARD_WIDGET_TYPES = [
  'news',
  'candlestick-chart',
  'portfolio-reconciliation',
  'auto-trader',
  'auto-trader-diagnostics',
  'capital-allocation',
  'orders-positions',
  'learning-evidence',
  'auto-trader-strategy-performance',
  'auto-trader-excursions',
  'auto-trader-execution-check',
  'auto-trader-scout-positions',
] as const satisfies readonly DashboardWidgetType[];

export const DASHBOARD_WIDGET_GROUPS: {
  label: string;
  types: readonly DashboardWidgetType[];
}[] = [
  {
    label: 'Markets',
    types: ['news', 'candlestick-chart'],
  },
  {
    label: 'Portfolio',
    types: ['portfolio-reconciliation'],
  },
  {
    label: 'Auto Trader',
    types: [
      'auto-trader',
      'orders-positions',
      'auto-trader-execution-check',
      'capital-allocation',
      'auto-trader-excursions',
    ],
  },
  {
    label: 'Strategy',
    types: ['auto-trader-strategy-performance'],
  },
  {
    label: 'Decision Funnel',
    types: ['auto-trader-diagnostics'],
  },
  {
    label: 'Learning',
    types: ['learning-evidence'],
  },
  {
    label: 'Scout',
    types: ['auto-trader-scout-positions'],
  },
];

export const DEFAULT_WIDGET_TYPES: readonly DashboardWidgetType[] = [
  'portfolio-reconciliation',
];

export const WIDGET_LABELS: Record<DashboardWidgetType, string> = {
  news: 'Crypto news & signals',
  'candlestick-chart': 'Candlestick chart',
  positions: 'Orders',
  fills: 'Fills',
  pnl: 'P&L',
  account: 'Account',
  'portfolio-reconciliation': 'Portfolio & Reconciliation',
  risk: 'Portfolio Risk',
  'close-insights': 'Close-out insights',
  hedging: 'Hedging',
  'auto-trader': 'Controls & Safety',
  'dated-carry': 'Dated futures carry',
  'capital-allocation': 'Capital Allocation',
  'orders-positions': 'Orders & Positions',
  'learning-evidence': 'Learning & Evidence Acquisition',
  'auto-trader-diagnostics': 'Decision Funnel',
  'auto-trader-learning-decisions': 'Learning decisions',
  'auto-trader-learning-realized': 'Realized learning results',
  'auto-trader-learning-scouts': 'Scout experiments',
  'learning-scout-activity': 'Learning Scout activity',
  'auto-trader-outcomes': 'AutoTrader outcomes',
  'auto-trader-strategy-performance': 'Strategy Performance',
  'auto-trader-excursions': 'Excursions',
  'auto-trader-execution-check': 'Execution Quality',
  'auto-trader-completed-positions': 'AutoTrader closed positions',
  'auto-trader-live-positions': 'AutoTrader live positions',
  'auto-trader-scout-positions': 'Scout outcomes',
  'auto-trader-scout-replay': 'Scout replay history',
  'walk-forward': 'Walk-forward data',
  'execution-fees': 'Execution fees',
};

export const DASHBOARD_STORAGE_KEYS = {
  layout: 'market-dashboard-layout',
  layouts: 'market-dashboard-layouts',
  activeLayout: 'market-dashboard-active-layout',
} as const;

export const WORKSPACE_LAYOUT_CONFIG: WorkspaceLayoutConfig<DashboardWidgetType> =
  {
    widgetTypes: DASHBOARD_WIDGET_TYPES,
    defaultWidgetTypes: DEFAULT_WIDGET_TYPES,
    symbolWidgetTypes: [],
    storageKeys: DASHBOARD_STORAGE_KEYS,
  };
