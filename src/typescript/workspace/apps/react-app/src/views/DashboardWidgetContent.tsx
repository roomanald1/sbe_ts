import { lazy, memo, Suspense, type ReactNode } from 'react';
import {
  UnavailableDashboardWidget,
  type DashboardWidget,
} from '@workspace/ui-platform';
import { preloadDashboardWidget } from '../dashboard/preload';
import type { Connection } from '../connection';
import type { CandlestickAnalysis } from '../models/CandlestickDrawing';
import type { CandlestickWidgetConfig } from '../models/CandlestickChartModel';

type Props = {
  widget: DashboardWidget;
  connection: Connection;
  candlestickAnalyses: CandlestickAnalysis[];
  onCandlestickConfigChange: (
    widgetId: string,
    config: CandlestickWidgetConfig,
  ) => void;
  onCandlestickAnalysesChange: (analyses: CandlestickAnalysis[]) => void;
};

const PortfolioReconciliationWidget = lazy(() =>
  import('./PortfolioReconciliationWidget').then((module) => ({
    default: module.PortfolioReconciliationWidget,
  })),
);
const OrdersPositionsWidget = lazy(() =>
  import('./OrdersPositionsWidget').then((module) => ({
    default: module.OrdersPositionsWidget,
  })),
);
const AutoTrader = lazy(() =>
  import('./AutoTrader').then((module) => ({ default: module.AutoTrader })),
);
const AutoTraderDiagnostics = lazy(() =>
  import('./AutoTraderDiagnostics').then((module) => ({
    default: module.AutoTraderDiagnostics,
  })),
);
const CapitalAllocationWidget = lazy(() =>
  import('./CapitalAllocationWidget').then((module) => ({
    default: module.CapitalAllocationWidget,
  })),
);
const LearningEvidenceWidget = lazy(() =>
  import('./LearningEvidenceWidget').then((module) => ({
    default: module.LearningEvidenceWidget,
  })),
);
const AutoTraderStrategyPerformanceWidget = lazy(() =>
  import('./AutoTraderStrategyPerformanceWidget').then((module) => ({
    default: module.AutoTraderStrategyPerformanceWidget,
  })),
);
const AutoTraderExcursionsWidget = lazy(() =>
  import('./AutoTraderExcursionsWidget').then((module) => ({
    default: module.AutoTraderExcursionsWidget,
  })),
);
const AutoTraderExecutionCheck = lazy(() =>
  import('./AutoTraderExecutionCheck').then((module) => ({
    default: module.AutoTraderExecutionCheck,
  })),
);
const ScoutOutcomesWidget = lazy(() =>
  import('./ScoutOutcomesWidget').then((module) => ({
    default: module.ScoutOutcomesWidget,
  })),
);
const NewsTicker = lazy(() =>
  import('./NewsTicker').then((module) => ({ default: module.NewsTicker })),
);
const CandlestickChartWidget = lazy(() =>
  import('./CandlestickChartWidget').then((module) => ({
    default: module.CandlestickChartWidget,
  })),
);

function DashboardWidgetContentComponent(props: Props): ReactNode {
  const { widget } = props;
  let content: ReactNode;
  switch (widget.type) {
    case 'candlestick-chart':
      content = (
        <CandlestickChartWidget
          widget={widget}
          connection={props.connection}
          analyses={props.candlestickAnalyses}
          onWidgetConfigChange={props.onCandlestickConfigChange}
          onAnalysesChange={props.onCandlestickAnalysesChange}
        />
      );
      break;
    case 'portfolio-reconciliation':
      content = <PortfolioReconciliationWidget />;
      break;
    case 'auto-trader':
      content = <AutoTrader />;
      break;
    case 'auto-trader-diagnostics':
      content = <AutoTraderDiagnostics />;
      break;
    case 'capital-allocation':
      content = <CapitalAllocationWidget widgetId={widget.id} />;
      break;
    case 'orders-positions':
      content = <OrdersPositionsWidget />;
      break;
    case 'learning-evidence':
      content = <LearningEvidenceWidget />;
      break;
    case 'auto-trader-strategy-performance':
      content = <AutoTraderStrategyPerformanceWidget widgetId={widget.id} />;
      break;
    case 'auto-trader-excursions':
      content = <AutoTraderExcursionsWidget />;
      break;
    case 'auto-trader-execution-check':
      content = <AutoTraderExecutionCheck />;
      break;
    case 'auto-trader-scout-positions':
      content = <ScoutOutcomesWidget />;
      break;
    case 'news':
      content = <NewsTicker streamKey={widget.id} />;
      break;
    default:
      content = <UnavailableDashboardWidget type={widget.type} />;
  }
  return (
    <Suspense
      fallback={
        <div
          className="dashboard-widget-loading"
          role="status"
          aria-live="polite"
        >
          Loading panel…
        </div>
      }
    >
      {content}
    </Suspense>
  );
}

export const DashboardWidgetContent = memo(
  DashboardWidgetContentComponent,
  (previous, next) =>
    previous.widget === next.widget &&
    previous.connection === next.connection &&
    previous.candlestickAnalyses === next.candlestickAnalyses,
);

export { preloadDashboardWidget };
