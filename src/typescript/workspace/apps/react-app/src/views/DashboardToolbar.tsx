import {
  DASHBOARD_WIDGET_GROUPS,
  WIDGET_LABELS,
  type DashboardWidgetType,
} from '../dashboard/widget_catalog';
import type { SavedDashboardLayout } from '@workspace/ui-platform';

type Props = {
  layouts: SavedDashboardLayout<DashboardWidgetType>[];
  activeLayoutId: string;
  onChooseLayout: (id: string) => void;
  name: string;
  onNameChange: (name: string) => void;
  onSave: () => void;
  onRenameStart: () => void;
  widgetStoreOpen: boolean;
  onWidgetStoreToggle: () => void;
  onAddWidget: (type: DashboardWidgetType) => void;
  singleWidgetView: boolean;
  onToggleViewMode: () => void;
};

export function DashboardToolbar(props: Props) {
  const {
    layouts,
    activeLayoutId,
    onChooseLayout,
    name,
    onNameChange,
    onSave,
    onRenameStart,
    widgetStoreOpen,
    onWidgetStoreToggle,
    onAddWidget,
    singleWidgetView,
    onToggleViewMode,
  } = props;
  return (
    <nav className="feed-controls" aria-label="Main navigation">
      <div className="workspace-controls">
        <button
          className="workspace-save-button dashboard-view-toggle"
          type="button"
          aria-label={
            singleWidgetView
              ? 'Switch to resizable dashboard view'
              : 'Switch to single-widget view'
          }
          aria-pressed={singleWidgetView}
          onClick={onToggleViewMode}
        >
          {singleWidgetView ? (
            <>
              <span className="dashboard-toggle-full-label">
                Resizable grid
              </span>
              <span className="dashboard-toggle-compact-label">Grid</span>
            </>
          ) : (
            'Single widget'
          )}
        </button>
        <label className="workspace-selector">
          <span>WORKSPACE</span>
          <select
            aria-label="Choose workspace layout"
            value={activeLayoutId}
            onChange={(event) => onChooseLayout(event.target.value)}
          >
            {layouts.map((layout) => (
              <option key={layout.id} value={layout.id}>
                {layout.name}
              </option>
            ))}
          </select>
        </label>
        <button
          className="workspace-save-button"
          type="button"
          aria-label="Rename workspace layout"
          onClick={onRenameStart}
        >
          Rename
        </button>
        <input
          className="workspace-name-input"
          aria-label="Workspace layout name"
          placeholder="Save layout as..."
          value={name}
          onChange={(event) => onNameChange(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter') onSave();
          }}
        />
        <button
          className="workspace-save-button"
          type="button"
          onClick={onSave}
          disabled={!name.trim()}
        >
          Save
        </button>
      </div>
      <details className="compact-layout-tools">
        <summary>Layout</summary>
        <div className="compact-layout-tools-panel" aria-label="Layout actions">
          <input
            aria-label="Compact workspace layout name"
            placeholder="Layout name"
            value={name}
            onChange={(event) => onNameChange(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') onSave();
            }}
          />
          <div>
            <button type="button" onClick={onRenameStart}>
              Rename
            </button>
            <button type="button" onClick={onSave} disabled={!name.trim()}>
              Save
            </button>
          </div>
        </div>
      </details>
      <div className="widget-store-menu">
        <button
          className="widget-store-toggle"
          type="button"
          aria-label="Add widget"
          aria-expanded={widgetStoreOpen}
          aria-controls="widget-store-dropdown"
          onClick={onWidgetStoreToggle}
        >
          +
        </button>
        {widgetStoreOpen && (
          <div
            className="widget-store-dropdown"
            id="widget-store-dropdown"
            aria-label="Add a dashboard widget"
          >
            {DASHBOARD_WIDGET_GROUPS.map((group) => (
              <div
                className="widget-store-group"
                key={group.label}
                onMouseEnter={(event) => {
                  const item = event.currentTarget;
                  const submenu = item.querySelector<HTMLElement>(
                    '.widget-store-submenu',
                  );
                  if (!submenu) return;
                  const rect = item.getBoundingClientRect();
                  const width = Math.min(240, window.innerWidth - 16);
                  submenu.style.maxHeight = `${window.innerHeight - 16}px`;
                  submenu.style.setProperty('--submenu-width', `${width}px`);
                  submenu.style.top = `${Math.max(8, Math.min(rect.top, window.innerHeight - submenu.offsetHeight - 8))}px`;
                  submenu.style.left = `${rect.right + width <= window.innerWidth ? rect.right : Math.max(8, rect.left - width)}px`;
                }}
                onFocus={(event) => {
                  const item = event.currentTarget;
                  const submenu = item.querySelector<HTMLElement>(
                    '.widget-store-submenu',
                  );
                  if (!submenu) return;
                  const rect = item.getBoundingClientRect();
                  const width = Math.min(240, window.innerWidth - 16);
                  submenu.style.maxHeight = `${window.innerHeight - 16}px`;
                  submenu.style.setProperty('--submenu-width', `${width}px`);
                  submenu.style.top = `${Math.max(8, Math.min(rect.top, window.innerHeight - submenu.offsetHeight - 8))}px`;
                  submenu.style.left = `${rect.right + width <= window.innerWidth ? rect.right : Math.max(8, rect.left - width)}px`;
                }}
              >
                <button
                  type="button"
                  className="widget-store-group-toggle"
                  aria-haspopup="true"
                >
                  {group.label}
                  <span aria-hidden="true">›</span>
                </button>
                <div className="widget-store-submenu">
                  {group.types.map((type) => (
                    <button
                      type="button"
                      key={type}
                      onClick={() => onAddWidget(type)}
                    >
                      Add {WIDGET_LABELS[type]}
                    </button>
                  ))}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </nav>
  );
}
