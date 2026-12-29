import {
  DEFAULT_WIDGET_HEIGHT,
  DEFAULT_WIDGET_WIDTH,
  type DashboardWidget,
} from '@workspace/ui-platform';
import type { DashboardWidgetType } from './widget_catalog';

export type DashboardScreenTheme =
  | 'overview'
  | 'decisions'
  | 'market'
  | 'strategies'
  | 'portfolio'
  | 'allocation'
  | 'orders'
  | 'history'
  | 'learning'
  | 'scouts';

export const DASHBOARD_SCREEN_DEFINITIONS: {
  theme: DashboardScreenTheme;
  label: string;
  description: string;
  widgets: readonly DashboardWidgetType[];
}[] = [
  {
    theme: 'overview',
    label: 'Overview',
    description: 'Portfolio performance and reconciliation.',
    widgets: ['portfolio-reconciliation'],
  },
  {
    theme: 'decisions',
    label: 'Decision Funnel',
    description: 'Recorded decision stages, gates and evidence.',
    widgets: ['auto-trader-diagnostics'],
  },
  {
    theme: 'market',
    label: 'Market & Insights',
    description: 'Market candles, overlays and the existing news feed.',
    widgets: ['candlestick-chart', 'news'],
  },
  {
    theme: 'strategies',
    label: 'Strategies & QEPR',
    description: 'Strategy catalog and performance evidence.',
    widgets: ['auto-trader-strategy-performance'],
  },
  {
    theme: 'portfolio',
    label: 'Trading & Portfolio',
    description: 'Portfolio performance and reconciliation.',
    widgets: ['portfolio-reconciliation'],
  },
  {
    theme: 'allocation',
    label: 'Capital Allocation',
    description:
      'Shared-pool capital, deployed exposure and candidate eligibility.',
    widgets: ['capital-allocation'],
  },
  {
    theme: 'orders',
    label: 'Orders & Positions',
    description: 'Live order activity, open positions and protection status.',
    widgets: ['orders-positions'],
  },
  {
    theme: 'history',
    label: 'Trade History',
    description: 'Recorded trade outcomes and excursion history.',
    widgets: ['auto-trader-excursions'],
  },
  {
    theme: 'learning',
    label: 'Learning',
    description: 'Observed learning evidence, outcomes and review state.',
    widgets: ['learning-evidence'],
  },
  {
    theme: 'scouts',
    label: 'Scouts',
    description: 'Recorded Scout outcomes and evidence coverage.',
    widgets: ['auto-trader-scout-positions'],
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
  'capital-allocation': 'allocation',
  'orders-positions': 'orders',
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

export function resolveDashboardScreenWidgets(
  theme: DashboardScreenTheme,
  existingWidgets: DashboardWidget<DashboardWidgetType>[],
): DashboardWidget<DashboardWidgetType>[] {
  const definition = DASHBOARD_SCREEN_DEFINITIONS.find(
    (screen) => screen.theme === theme,
  );
  if (!definition) return [];
  if (theme === 'market') {
    const charts = existingWidgets.filter(
      (widget) => widget.type === 'candlestick-chart',
    );
    const news = existingWidgets.find((widget) => widget.type === 'news');
    return [
      ...(charts.length
        ? charts
        : [
            {
              id: 'single-screen-market-candlestick-chart',
              type: 'candlestick-chart' as const,
              symbol: '',
              x: 0,
              y: 0,
              w: DEFAULT_WIDGET_WIDTH,
              h: DEFAULT_WIDGET_HEIGHT,
              collapsed: false,
            },
          ]),
      ...(news
        ? [news]
        : [
            {
              id: 'single-screen-market-news',
              type: 'news' as const,
              symbol: '',
              x: 0,
              y: 0,
              w: DEFAULT_WIDGET_WIDTH,
              h: DEFAULT_WIDGET_HEIGHT,
              collapsed: false,
            },
          ]),
    ];
  }
  return definition.widgets.map(
    (type) =>
      existingWidgets.find((widget) => widget.type === type) ?? {
        id: `single-screen-${theme}-${type}`,
        type,
        symbol: '',
        x: 0,
        y: 0,
        w: DEFAULT_WIDGET_WIDTH,
        h: DEFAULT_WIDGET_HEIGHT,
        collapsed: false,
      },
  );
}

/** Map existing data-backed widgets to the closest approved screen palette. */
export function getDashboardScreenTheme(
  type: DashboardWidgetType,
): DashboardScreenTheme {
  return THEME_BY_WIDGET[type] ?? 'overview';
}
