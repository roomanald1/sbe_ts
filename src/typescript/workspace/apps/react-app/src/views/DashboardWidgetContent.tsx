import { memo, type ReactNode } from 'react';
import type { Connection, ConnectionState, FeedSource } from '../connection';
import type { PriceChanges } from '../price_change_data';
import {
  UnavailableDashboardWidget,
  type DashboardWidget,
} from '@workspace/ui-platform';
import { Positions } from './Positions';
import { Fills } from './Fills';
import { Pnl } from './Pnl';
import { Account } from './Account';
import { PortfolioReconciliationWidget } from './PortfolioReconciliationWidget';
import { OrdersPositionsWidget } from './OrdersPositionsWidget';
import { PortfolioRisk } from './PortfolioRisk';
import { CloseInsights } from './CloseInsights';
import { Hedging } from './Hedging';
import { AutoTrader } from './AutoTrader';
import { DatedCarry } from './DatedCarry';
import { AutoTraderDiagnostics } from './AutoTraderDiagnostics';
import { CapitalAllocationWidget } from './CapitalAllocationWidget';
import { LearningEvidenceWidget } from './LearningEvidenceWidget';
import { AutoTraderLearningWidget } from './AutoTraderLearningWidget';
import { AutoTraderOutcomes } from './AutoTraderOutcomes';
import { AutoTraderStrategyPerformanceWidget } from './AutoTraderStrategyPerformanceWidget';
import { AutoTraderExcursionsWidget } from './AutoTraderExcursionsWidget';
import { AutoTraderExecutionCheck } from './AutoTraderExecutionCheck';
import { AutoTraderScouts } from './AutoTraderScouts';
import { LearningScoutActivityWidget } from './LearningScoutActivityWidget';
import { AutoTraderScoutReplay } from './AutoTraderScoutReplay';
import { ExecutionFees } from './ExecutionFees';
import { NewsTicker } from './NewsTicker';
import { WalkForwardWidget } from './WalkForwardWidget';

type Props = {
  widget: DashboardWidget;
  prices: PriceChanges;
  connection: Connection;
  feedSource: FeedSource;
  connectionState: ConnectionState;
  selectionSymbols: string[];
  paused: boolean;
  onTrade: (symbol: string, side?: 'buy' | 'sell') => void;
};

function DashboardWidgetContentComponent(props: Props): ReactNode {
  const { widget, prices, connection, selectionSymbols, paused, onTrade } =
    props;
  switch (widget.type) {
    case 'positions':
      return (
        <Positions
          connection={connection}
          symbols={selectionSymbols}
          paused={paused}
        />
      );
    case 'fills':
      return <Fills paused={paused} />;
    case 'pnl':
      return <Pnl connection={connection} paused={paused} />;
    case 'account':
      return <Account />;
    case 'portfolio-reconciliation':
      return <PortfolioReconciliationWidget />;
    case 'risk':
      return <PortfolioRisk connection={connection} paused={paused} />;
    case 'close-insights':
      return (
        <CloseInsights
          histories={prices.histories}
          paused={paused}
          onTradeSymbol={onTrade}
        />
      );
    case 'hedging':
      return <Hedging paused={paused} />;
    case 'auto-trader':
      return <AutoTrader />;
    case 'dated-carry':
      return <DatedCarry />;
    case 'auto-trader-diagnostics':
      return <AutoTraderDiagnostics />;
    case 'capital-allocation':
      return <CapitalAllocationWidget widgetId={widget.id} />;
    case 'orders-positions':
      return <OrdersPositionsWidget />;
    case 'learning-evidence':
      return <LearningEvidenceWidget />;
    case 'auto-trader-learning-decisions':
      return <AutoTraderLearningWidget section="decisions" />;
    case 'auto-trader-learning-realized':
      return <AutoTraderLearningWidget section="realized" />;
    case 'auto-trader-learning-scouts':
      return <AutoTraderLearningWidget section="scouts" />;
    case 'learning-scout-activity':
      return <LearningScoutActivityWidget />;
    case 'auto-trader-outcomes':
      return <AutoTraderOutcomes ticks={prices.ticks} />;
    case 'auto-trader-strategy-performance':
      return <AutoTraderStrategyPerformanceWidget widgetId={widget.id} />;
    case 'auto-trader-excursions':
      return <AutoTraderExcursionsWidget />;
    case 'auto-trader-execution-check':
      return <AutoTraderExecutionCheck />;
    case 'auto-trader-completed-positions':
      return <AutoTraderOutcomes closedOnly />;
    case 'auto-trader-live-positions':
      return <AutoTraderOutcomes ticks={prices.ticks} liveOnly />;
    case 'auto-trader-scout-positions':
      return <AutoTraderScouts />;
    case 'auto-trader-scout-replay':
      return <AutoTraderScoutReplay />;
    case 'execution-fees':
      return <ExecutionFees />;
    case 'walk-forward':
      return <WalkForwardWidget />;
    case 'news':
      return <NewsTicker streamKey={widget.id} />;
    default:
      return <UnavailableDashboardWidget type={widget.type} />;
  }
}

const priceDrivenWidgets = new Set<DashboardWidget['type']>([
  'close-insights',
  'auto-trader-outcomes',
  'auto-trader-live-positions',
  'auto-trader-scout-positions',
]);

export const DashboardWidgetContent = memo(
  DashboardWidgetContentComponent,
  (previous, next) =>
    previous.widget === next.widget &&
    previous.connection === next.connection &&
    previous.feedSource === next.feedSource &&
    previous.connectionState === next.connectionState &&
    previous.selectionSymbols === next.selectionSymbols &&
    previous.paused === next.paused &&
    previous.onTrade === next.onTrade &&
    (!priceDrivenWidgets.has(next.widget.type) ||
      previous.prices === next.prices),
);
