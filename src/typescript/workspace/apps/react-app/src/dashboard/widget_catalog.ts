import type { WorkspaceLayoutConfig } from '@workspace/ui-platform';

export const DASHBOARD_WIDGET_TYPES = [
  'news',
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

export const DASHBOARD_WIDGET_GROUPS: {
  label: string;
  types: readonly DashboardWidgetType[];
}[] = [
  {
    label: 'Markets',
    types: ['news'],
  },
  {
    label: 'Portfolio',
    types: [
      'positions',
      'fills',
      'pnl',
      'account',
      'portfolio-reconciliation',
      'risk',
      'close-insights',
      'hedging',
      'execution-fees',
      'dated-carry',
    ],
  },
  {
    label: 'Auto Trader',
    types: [
      'auto-trader',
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
    ],
  },
];

export const DEFAULT_WIDGET_TYPES: readonly DashboardWidgetType[] = ['risk'];

export const WIDGET_LABELS: Record<DashboardWidgetType, string> = {
  news: 'Crypto news & signals',
  positions: 'Orders',
  fills: 'Fills',
  pnl: 'P&L',
  account: 'Account',
  'portfolio-reconciliation': 'Portfolio and reconciliation',
  risk: 'Portfolio Risk',
  'close-insights': 'Close-out insights',
  hedging: 'Hedging',
  'auto-trader': 'Auto Trader',
  'dated-carry': 'Dated futures carry',
  'capital-allocation': 'Capital allocation',
  'orders-positions': 'Orders & positions',
  'learning-evidence': 'Learning evidence',
  'auto-trader-diagnostics': 'Auto Trader diagnostics',
  'auto-trader-learning-decisions': 'Learning decisions',
  'auto-trader-learning-realized': 'Realized learning results',
  'auto-trader-learning-scouts': 'Scout experiments',
  'learning-scout-activity': 'Learning Scout activity',
  'auto-trader-outcomes': 'AutoTrader outcomes',
  'auto-trader-strategy-performance': 'Strategy performance',
  'auto-trader-excursions': 'Excursions & exit analysis',
  'auto-trader-execution-check': 'Execution check',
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
