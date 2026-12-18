import { memo, type ReactNode } from 'react';
import {
  UnavailableDashboardWidget,
  type DashboardWidget,
} from '@workspace/ui-platform';
import { PortfolioReconciliationWidget } from './PortfolioReconciliationWidget';
import { OrdersPositionsWidget } from './OrdersPositionsWidget';
import { AutoTrader } from './AutoTrader';
import { AutoTraderDiagnostics } from './AutoTraderDiagnostics';
import { CapitalAllocationWidget } from './CapitalAllocationWidget';
import { LearningEvidenceWidget } from './LearningEvidenceWidget';
import { AutoTraderStrategyPerformanceWidget } from './AutoTraderStrategyPerformanceWidget';
import { AutoTraderExcursionsWidget } from './AutoTraderExcursionsWidget';
import { AutoTraderExecutionCheck } from './AutoTraderExecutionCheck';
import { ScoutOutcomesWidget } from './ScoutOutcomesWidget';
import { NewsTicker } from './NewsTicker';
import { CandlestickChartWidget } from './CandlestickChartWidget';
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

function DashboardWidgetContentComponent(props: Props): ReactNode {
  const { widget } = props;
  switch (widget.type) {
    case 'candlestick-chart':
      return (
        <CandlestickChartWidget
          widget={widget}
          connection={props.connection}
          analyses={props.candlestickAnalyses}
          onWidgetConfigChange={props.onCandlestickConfigChange}
          onAnalysesChange={props.onCandlestickAnalysesChange}
        />
      );
    case 'portfolio-reconciliation':
      return <PortfolioReconciliationWidget />;
    case 'auto-trader':
      return <AutoTrader />;
    case 'auto-trader-diagnostics':
      return <AutoTraderDiagnostics />;
    case 'capital-allocation':
      return <CapitalAllocationWidget widgetId={widget.id} />;
    case 'orders-positions':
      return <OrdersPositionsWidget />;
    case 'learning-evidence':
      return <LearningEvidenceWidget />;
    case 'auto-trader-strategy-performance':
      return <AutoTraderStrategyPerformanceWidget widgetId={widget.id} />;
    case 'auto-trader-excursions':
      return <AutoTraderExcursionsWidget />;
    case 'auto-trader-execution-check':
      return <AutoTraderExecutionCheck />;
    case 'auto-trader-scout-positions':
      return <ScoutOutcomesWidget />;
    case 'news':
      return <NewsTicker streamKey={widget.id} />;
    default:
      return <UnavailableDashboardWidget type={widget.type} />;
  }
}

export const DashboardWidgetContent = memo(
  DashboardWidgetContentComponent,
  (previous, next) =>
    previous.widget === next.widget &&
    previous.connection === next.connection &&
    previous.candlestickAnalyses === next.candlestickAnalyses,
);
