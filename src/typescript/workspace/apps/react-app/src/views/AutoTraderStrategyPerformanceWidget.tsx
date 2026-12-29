import { QeprCandidateCatalogPanel } from './QeprCandidateCatalogPanel';

type AutoTraderStrategyPerformanceWidgetProps = {
  widgetId?: string;
};

/** The Strategies screen has one performance view and a per-strategy inspector. */
export function AutoTraderStrategyPerformanceWidget({
  widgetId,
}: AutoTraderStrategyPerformanceWidgetProps) {
  void widgetId;
  return <QeprCandidateCatalogPanel />;
}
