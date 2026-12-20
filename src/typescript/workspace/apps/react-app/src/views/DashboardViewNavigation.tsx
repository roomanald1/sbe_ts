import type { DashboardWidget } from '@workspace/ui-platform';
import {
  WIDGET_LABELS,
  type DashboardWidgetType,
} from '../dashboard/widget_catalog';

type Props = {
  widgets: DashboardWidget<DashboardWidgetType>[];
  selectedWidgetId: string;
  onChoose: (id: string) => void;
};

/** Full navigation on roomier layouts; compact selector avoids a multi-row menu. */
export function DashboardViewNavigation({
  widgets,
  selectedWidgetId,
  onChoose,
}: Props) {
  const activeWidgetId = widgets.some(
    (widget) => widget.id === selectedWidgetId,
  )
    ? selectedWidgetId
    : (widgets[0]?.id ?? '');

  return (
    <>
      <nav className="dashboard-view-menu" aria-label="Dashboard views">
        {widgets.map((widget) => {
          const label =
            WIDGET_LABELS[widget.type] ?? `Unavailable widget · ${widget.type}`;
          return (
            <button
              type="button"
              key={widget.id}
              className="dashboard-view-menu-item"
              aria-current={activeWidgetId === widget.id ? 'page' : undefined}
              title={label}
              onClick={() => onChoose(widget.id)}
            >
              {label}
            </button>
          );
        })}
      </nav>
      <label className="dashboard-view-select-wrap">
        <span>Widget</span>
        <select
          aria-label="Choose dashboard widget"
          className="dashboard-view-select"
          value={activeWidgetId}
          onChange={(event) => onChoose(event.target.value)}
        >
          {widgets.map((widget) => (
            <option key={widget.id} value={widget.id}>
              {WIDGET_LABELS[widget.type] ??
                `Unavailable widget · ${widget.type}`}
            </option>
          ))}
        </select>
      </label>
    </>
  );
}
