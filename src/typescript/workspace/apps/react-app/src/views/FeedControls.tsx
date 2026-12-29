import { createPortal } from 'react-dom';
import { Fragment, useEffect, useRef, useState, type ReactNode } from 'react';
import type { Connection, ConnectionState } from '../connection';
import { DashboardWidgetContent } from './DashboardWidgetContent';
import { DashboardWidgetFrame } from '@workspace/ui-platform';
import { DashboardToolbar } from './DashboardToolbar';
import { DashboardViewNavigation } from './DashboardViewNavigation';
import { useDashboardLayout } from '@workspace/ui-platform';
import type { DashboardWidget } from '@workspace/ui-platform';
import type { CandlestickAnalysis } from '../models/CandlestickDrawing';
import type { CandlestickWidgetConfig } from '../models/CandlestickChartModel';
import {
  DASHBOARD_WIDGET_GROUPS,
  WORKSPACE_LAYOUT_CONFIG,
  WIDGET_LABELS,
  type DashboardWidgetType,
} from '../dashboard/widget_catalog';
import {
  DASHBOARD_SCREEN_DEFINITIONS,
  getDashboardScreenTheme,
  resolveDashboardScreenWidgets,
  type DashboardScreenTheme,
} from '../dashboard/screen_visual_theme';
import { dashboardScreenUrl } from '../dashboard/strategy_route';
import {
  DEFAULT_WIDGET_HEIGHT,
  DEFAULT_WIDGET_WIDTH,
} from '@workspace/ui-platform';
type FeedControlsProps = {
  connection: Connection;
  connectionState: ConnectionState;
};

const EMPTY_CANDLE_ANALYSES: CandlestickAnalysis[] = [];
const DASHBOARD_VIEW_MODE_KEY = 'market-dashboard-view-mode';
const DASHBOARD_SELECTED_WIDGET_KEY = 'market-dashboard-selected-widget';
const DASHBOARD_SELECTED_SCREEN_KEY = 'market-dashboard-selected-screen';
const MARKET_CHART_LAYOUT_KEY = 'market-chart-layout-count';

function loadSingleWidgetView(): boolean {
  try {
    // The approved landing experience is the screen navigator. Keep an
    // explicitly saved grid preference, but do not hide the new screens from
    // users who have never selected a dashboard mode.
    return window.localStorage.getItem(DASHBOARD_VIEW_MODE_KEY) !== 'grid';
  } catch {
    return true;
  }
}

function loadSelectedWidgetId(): string {
  try {
    return window.localStorage.getItem(DASHBOARD_SELECTED_WIDGET_KEY) ?? '';
  } catch {
    return '';
  }
}

function loadSelectedScreen(): DashboardScreenTheme | null {
  try {
    const routed = new URLSearchParams(window.location.search).get('screen');
    const routeScreen = DASHBOARD_SCREEN_DEFINITIONS.find(
      (screen) => screen.theme === routed,
    )?.theme;
    if (routeScreen) return routeScreen;
    const saved = window.localStorage.getItem(DASHBOARD_SELECTED_SCREEN_KEY);
    return (
      DASHBOARD_SCREEN_DEFINITIONS.find((screen) => screen.theme === saved)
        ?.theme ?? null
    );
  } catch {
    return null;
  }
}

export function FeedControls({
  connection,
  connectionState,
}: FeedControlsProps) {
  const [workspaceWidgetMenu, setWorkspaceWidgetMenu] = useState<{
    x: number;
    y: number;
  } | null>(null);
  const [singleWidgetView, setSingleWidgetView] =
    useState(loadSingleWidgetView);
  const [selectedWidgetId, setSelectedWidgetId] =
    useState(loadSelectedWidgetId);
  const [selectedScreen, setSelectedScreen] = useState(loadSelectedScreen);
  const [decisionStrategy, setDecisionStrategy] = useState(() =>
    typeof window === 'undefined'
      ? ''
      : (new URLSearchParams(window.location.search).get('strategy') ?? ''),
  );
  const [marketChartLayout, setMarketChartLayoutState] = useState<1 | 2 | 4>(
    () => {
      try {
        const stored = Number(
          window.localStorage.getItem(MARKET_CHART_LAYOUT_KEY),
        );
        return stored === 2 || stored === 4 ? stored : 1;
      } catch {
        return 1;
      }
    },
  );
  useEffect(() => {
    const syncScreenRoute = () => {
      const params = new URLSearchParams(window.location.search);
      const routed = params.get('screen');
      const routeScreen = DASHBOARD_SCREEN_DEFINITIONS.find(
        (screen) => screen.theme === routed,
      )?.theme;
      if (routeScreen && routeScreen !== 'decisions')
        window.history.replaceState(
          {},
          '',
          dashboardScreenUrl(window.location.href, routeScreen),
        );
      setSelectedScreen(routeScreen ?? loadSelectedScreen());
      setDecisionStrategy(
        routeScreen === 'decisions' ? (params.get('strategy') ?? '') : '',
      );
    };
    syncScreenRoute();
    window.addEventListener('popstate', syncScreenRoute);
    return () => window.removeEventListener('popstate', syncScreenRoute);
  }, []);
  const dropPreviewRef = useRef<HTMLDivElement>(null);
  const layout = useDashboardLayout('', WORKSPACE_LAYOUT_CONFIG);
  const {
    savedLayouts,
    activeLayoutId,
    widgets: dashboardWidgets,
    setWidgets: setDashboardWidgets,
    widgetStoreOpen,
    setWidgetStoreOpen,
    draggingWidgetId,
    setDraggingWidgetId,
    resizePreview,
    setResizePreview,
    layoutNameInput,
    setLayoutNameInput,
    layoutRenameOpen,
    setLayoutRenameOpen,
    displayWidgets: displayWidgetLayout,
    chooseLayout,
    updateActiveLayoutMetadata,
    saveLayout,
    renameLayout,
    addWidget,
    removeWidget,
    moveWidget,
    resizeWidget,
    getLandingPosition,
  } = layout;

  const activeLayout = savedLayouts.find((item) => item.id === activeLayoutId);
  const selectedWidget =
    dashboardWidgets.find((widget) => widget.id === selectedWidgetId) ??
    dashboardWidgets[0];
  const selectedScreenTheme =
    selectedScreen ??
    (selectedWidget
      ? getDashboardScreenTheme(selectedWidget.type)
      : 'overview');
  const screenDefinition = DASHBOARD_SCREEN_DEFINITIONS.find(
    (screen) => screen.theme === selectedScreenTheme,
  )!;
  useEffect(() => {
    if (!singleWidgetView || selectedScreenTheme !== 'strategies') return;
    const content = document.querySelector<HTMLElement>(
      '.dashboard-single-content[data-screen-theme="strategies"]',
    );
    if (!content) return;

    const storageKey = `market-dashboard-scroll:${window.location.pathname}:strategies`;
    let savedScrollTop = 0;
    try {
      const stored = Number(window.sessionStorage.getItem(storageKey));
      savedScrollTop = Number.isFinite(stored) ? Math.max(0, stored) : 0;
    } catch {
      // Scroll restoration is a convenience and must not block the dashboard
      // when storage is unavailable.
    }
    let restorePending = savedScrollTop > 0;
    let restoreFallbackReached = false;
    const restoreScrollPosition = () => {
      if (!restorePending) return;
      const maxScrollTop = content.scrollHeight - content.clientHeight;
      if (maxScrollTop < savedScrollTop && !restoreFallbackReached) return;
      restorePending = false;
      content.scrollTop = Math.min(savedScrollTop, Math.max(0, maxScrollTop));
      persistScrollPosition();
    };

    const persistScrollPosition = () => {
      if (restorePending) return;
      try {
        window.sessionStorage.setItem(storageKey, String(content.scrollTop));
      } catch {
        // Ignore storage restrictions; ordinary scrolling remains available.
      }
    };
    const resizeObserver = new ResizeObserver(restoreScrollPosition);
    const composition = content.querySelector<HTMLElement>(
      '.dashboard-screen-composition',
    );
    if (composition) resizeObserver.observe(composition);
    const restoreTimeout = window.setTimeout(() => {
      restoreFallbackReached = true;
      restoreScrollPosition();
    }, 2000);
    requestAnimationFrame(restoreScrollPosition);
    content.addEventListener('scroll', persistScrollPosition, {
      passive: true,
    });
    return () => {
      persistScrollPosition();
      resizeObserver.disconnect();
      window.clearTimeout(restoreTimeout);
      content.removeEventListener('scroll', persistScrollPosition);
    };
  }, [singleWidgetView, selectedScreenTheme]);
  const resolvedScreenWidgets = resolveDashboardScreenWidgets(
    selectedScreenTheme,
    dashboardWidgets,
  );
  const screenWidgets =
    selectedScreenTheme === 'market'
      ? [
          ...resolvedScreenWidgets
            .filter((widget) => widget.type === 'candlestick-chart')
            .slice(0, marketChartLayout),
          ...resolvedScreenWidgets.filter(
            (widget) => widget.type !== 'candlestick-chart',
          ),
        ]
      : resolvedScreenWidgets;
  const marketChartWidgets = screenWidgets.filter(
    (widget) => widget.type === 'candlestick-chart',
  );
  const marketNewsWidget = screenWidgets.find(
    (widget) => widget.type === 'news',
  );
  const syncCrosshair =
    marketChartWidgets.length > 0 &&
    marketChartWidgets.every(
      (widget) =>
        (widget.candlestickConfig as CandlestickWidgetConfig | undefined)
          ?.syncCrosshair === true,
    );
  const syncVisibleTimeRange =
    marketChartWidgets.length > 0 &&
    marketChartWidgets.every(
      (widget) =>
        (widget.candlestickConfig as CandlestickWidgetConfig | undefined)
          ?.syncVisibleTimeRange === true,
    );
  const candlestickAnalyses = (activeLayout?.candlestickAnalyses ??
    EMPTY_CANDLE_ANALYSES) as CandlestickAnalysis[];
  const updateCandlestickWidgetConfig = (
    widgetId: string,
    config: CandlestickWidgetConfig,
  ) => {
    setDashboardWidgets((current) =>
      current.map((item) =>
        item.id === widgetId ? { ...item, candlestickConfig: config } : item,
      ),
    );
  };
  const updateCandlestickAnalyses = (analyses: CandlestickAnalysis[]) => {
    updateActiveLayoutMetadata('candlestickAnalyses', analyses);
  };

  const setMarketChartLayout = (count: 1 | 2 | 4) => {
    setMarketChartLayoutState(count);
    try {
      window.localStorage.setItem(MARKET_CHART_LAYOUT_KEY, String(count));
    } catch {
      // Dashboard layouts remain usable when browser storage is unavailable.
    }
    setDashboardWidgets((current) => {
      const charts = current.filter(
        (widget) => widget.type === 'candlestick-chart',
      );
      const template = charts[0] ?? {
        id: 'single-screen-market-candlestick-chart',
        type: 'candlestick-chart' as const,
        symbol: '',
        x: 0,
        y: 0,
        w: DEFAULT_WIDGET_WIDTH,
        h: DEFAULT_WIDGET_HEIGHT,
        collapsed: false,
      };
      const instruments = ['BTC-USDT', 'ETH-USDT', 'SOL-USDT', 'BNB-USDT'];
      const intervals = ['1h', '4h', '1d', '15m'] as const;
      while (charts.length < count) {
        const index = charts.length;
        charts.push({
          ...template,
          id: `market-chart-${Date.now()}-${index}`,
          x: (index % 2) * DEFAULT_WIDGET_WIDTH,
          y: Math.floor(index / 2) * DEFAULT_WIDGET_HEIGHT,
          candlestickConfig: {
            ...(template.candlestickConfig ?? {}),
            instrument: instruments[index % instruments.length],
            interval: intervals[index % intervals.length],
            syncCrosshair,
            syncVisibleTimeRange,
          },
        });
      }
      return current.some((widget) => widget.type === 'candlestick-chart')
        ? [
            ...current.filter((widget) => widget.type !== 'candlestick-chart'),
            ...charts,
          ]
        : [...current, ...charts];
    });
  };

  const setMarketChartSynchronization = (
    key: 'syncCrosshair' | 'syncVisibleTimeRange',
    enabled: boolean,
  ) => {
    setDashboardWidgets((current) =>
      current.map((widget) =>
        widget.type === 'candlestick-chart'
          ? {
              ...widget,
              candlestickConfig: {
                ...(widget.candlestickConfig as
                  | CandlestickWidgetConfig
                  | undefined),
                [key]: enabled,
              },
            }
          : widget,
      ),
    );
  };

  const toggleViewMode = () => {
    const next = !singleWidgetView;
    setSingleWidgetView(next);
    try {
      window.localStorage.setItem(
        DASHBOARD_VIEW_MODE_KEY,
        next ? 'single' : 'grid',
      );
    } catch {
      /* Browser storage is optional. */
    }
  };
  const chooseWidget = (id: string) => {
    setSelectedWidgetId(id);
    try {
      window.localStorage.setItem(DASHBOARD_SELECTED_WIDGET_KEY, id);
    } catch {
      /* Browser storage is optional. */
    }
  };
  const chooseScreen = (theme: DashboardScreenTheme) => {
    setSelectedScreen(theme);
    const url = dashboardScreenUrl(window.location.href, theme);
    window.history.pushState({}, '', url);
    try {
      window.localStorage.setItem(DASHBOARD_SELECTED_SCREEN_KEY, theme);
    } catch {
      /* Browser storage is optional. */
    }
    const existing = dashboardWidgets.find(
      (widget) => getDashboardScreenTheme(widget.type) === theme,
    );
    if (existing) chooseWidget(existing.id);
  };

  const renderWidget = (
    widget: DashboardWidget<DashboardWidgetType>,
    compact: boolean,
    layoutWidget: DashboardWidget<DashboardWidgetType> = widget,
  ): ReactNode => {
    const content = (
      <DashboardWidgetContent
        widget={widget}
        connection={connection}
        candlestickAnalyses={candlestickAnalyses}
        onCandlestickConfigChange={updateCandlestickWidgetConfig}
        onCandlestickAnalysesChange={updateCandlestickAnalyses}
      />
    );
    if (!compact) return content;
    const widgetLabel =
      WIDGET_LABELS[widget.type] ?? `Unavailable widget · ${widget.type}`;
    const description = widgetLabel;
    return (
      <DashboardWidgetFrame
        widget={widget}
        layout={layoutWidget}
        description={description}
        dragging={draggingWidgetId === widget.id}
        connected={connectionState === 'connected'}
        onDragStart={(dragged) => {
          setDraggingWidgetId(dragged.id);
        }}
        onDragEnd={() => {
          setDraggingWidgetId(null);
          if (dropPreviewRef.current)
            dropPreviewRef.current.style.display = 'none';
        }}
        onToggle={(id) =>
          setDashboardWidgets((current) =>
            current.map((item) =>
              item.id === id ? { ...item, collapsed: !item.collapsed } : item,
            ),
          )
        }
        onRemove={removeWidget}
        onResize={resizeWidget}
        onResizePreview={setResizePreview}
        screenTheme={getDashboardScreenTheme(widget.type)}
      >
        {content}
      </DashboardWidgetFrame>
    );
  };
  return (
    <>
      <DashboardToolbar
        layouts={savedLayouts}
        activeLayoutId={activeLayoutId}
        onChooseLayout={chooseLayout}
        name={layoutNameInput}
        onNameChange={setLayoutNameInput}
        onSave={saveLayout}
        onRenameStart={() => {
          const current = savedLayouts.find(
            (layout) => layout.id === activeLayoutId,
          );
          if (!current) return;
          setLayoutNameInput(current.name);
          setLayoutRenameOpen(true);
        }}
        widgetStoreOpen={widgetStoreOpen}
        onWidgetStoreToggle={() => setWidgetStoreOpen((open) => !open)}
        onAddWidget={(type) => {
          addWidget(type);
          setWidgetStoreOpen(false);
        }}
        singleWidgetView={singleWidgetView}
        onToggleViewMode={toggleViewMode}
      />

      <div
        className={`market-dashboard${singleWidgetView ? ' dashboard-single-view' : ''}`}
        data-screen-theme={singleWidgetView ? selectedScreenTheme : undefined}
        onContextMenu={(event) => {
          if (singleWidgetView) return;
          const target = event.target as HTMLElement;
          if (
            target.closest(
              'button, input, select, textarea, a, .dashboard-widget',
            )
          )
            return;
          event.preventDefault();
          setWorkspaceWidgetMenu({ x: event.clientX, y: event.clientY });
        }}
        onDragOver={(event) => {
          event.preventDefault();
          event.dataTransfer.dropEffect = 'move';
          const widgetId =
            event.dataTransfer.getData('text/widget-id') ||
            draggingWidgetId ||
            '';
          if (!widgetId) return;
          const landing = getLandingPosition(
            widgetId,
            event.clientX,
            event.clientY,
            event.currentTarget,
          );
          const preview = dropPreviewRef.current;
          if (preview) {
            if (!landing) {
              preview.style.display = 'none';
            } else {
              preview.style.display = 'block';
              const draggedWidget = dashboardWidgets.find(
                (widget) => widget.id === widgetId,
              );
              preview.dataset.collapsed = String(
                draggedWidget?.collapsed === true,
              );
              preview.style.gridColumn =
                landing.x +
                1 +
                ' / span ' +
                (draggedWidget?.w ?? DEFAULT_WIDGET_WIDTH);
              preview.style.gridRow =
                landing.y +
                1 +
                ' / span ' +
                (draggedWidget?.collapsed
                  ? 2
                  : (draggedWidget?.h ?? DEFAULT_WIDGET_HEIGHT));
            }
          }
        }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null))
            if (dropPreviewRef.current)
              dropPreviewRef.current.style.display = 'none';
        }}
        onDrop={(event) => {
          event.preventDefault();
          const widgetId =
            event.dataTransfer.getData('text/widget-id') ||
            draggingWidgetId ||
            '';
          const landing = getLandingPosition(
            widgetId,
            event.clientX,
            event.clientY,
            event.currentTarget,
          );
          if (landing) moveWidget(widgetId, landing.x, landing.y);
          setDraggingWidgetId(null);
          if (dropPreviewRef.current)
            dropPreviewRef.current.style.display = 'none';
        }}
      >
        {workspaceWidgetMenu && (
          <div
            className="widget-store-dropdown workspace-context-menu"
            style={{
              left: Math.min(workspaceWidgetMenu.x, window.innerWidth - 210),
              top: Math.min(workspaceWidgetMenu.y, window.innerHeight - 190),
            }}
            aria-label="Add a dashboard widget"
            onMouseLeave={() => setWorkspaceWidgetMenu(null)}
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
                      onClick={() => {
                        addWidget(type);
                        setWorkspaceWidgetMenu(null);
                      }}
                    >
                      Add {WIDGET_LABELS[type]}
                    </button>
                  ))}
                </div>
              </div>
            ))}
          </div>
        )}
        {singleWidgetView ? (
          <>
            <DashboardViewNavigation
              selectedTheme={selectedScreenTheme}
              onChoose={chooseScreen}
            />
            <section
              className="dashboard-single-content"
              data-screen-theme={selectedScreenTheme}
              aria-label="Selected dashboard screen"
            >
              <div
                className="dashboard-widget-content dashboard-screen-composition"
                data-screen-theme={selectedScreenTheme}
              >
                <header className="dashboard-screen-heading">
                  <h1>
                    {selectedScreenTheme === 'decisions'
                      ? `AutoTrader · Decision Funnel${decisionStrategy ? ` · ${decisionStrategy}` : ''}`
                      : screenDefinition.label}
                  </h1>
                  <p>
                    {selectedScreenTheme === 'decisions'
                      ? 'From signal to execution — where recorded decisions pass or stop, with evidence and drill-down.'
                      : screenDefinition.description}
                  </p>
                  {selectedScreenTheme === 'market' && (
                    <div
                      className="market-chart-layout-controls"
                      role="group"
                      aria-label="Chart layout"
                    >
                      <span>Chart layout</span>
                      {([1, 2, 4] as const).map((count) => (
                        <button
                          key={count}
                          type="button"
                          aria-pressed={marketChartLayout === count}
                          aria-label={`${count} chart${count === 1 ? '' : 's'} layout`}
                          onClick={() => setMarketChartLayout(count)}
                        >
                          {count}
                        </button>
                      ))}
                      <span>Each pane keeps its own symbol and timeframe.</span>
                      <label>
                        <input
                          type="checkbox"
                          aria-label="Synchronize chart crosshair"
                          checked={syncCrosshair}
                          onChange={(event) =>
                            setMarketChartSynchronization(
                              'syncCrosshair',
                              event.target.checked,
                            )
                          }
                        />
                        Sync crosshair
                      </label>
                      <label>
                        <input
                          type="checkbox"
                          aria-label="Synchronize visible time range"
                          checked={syncVisibleTimeRange}
                          onChange={(event) =>
                            setMarketChartSynchronization(
                              'syncVisibleTimeRange',
                              event.target.checked,
                            )
                          }
                        />
                        Sync time range
                      </label>
                    </div>
                  )}
                </header>
                {selectedScreenTheme === 'market' ? (
                  <>
                    <div
                      className={`market-chart-layout market-chart-layout-${marketChartLayout}`}
                      data-chart-count={marketChartLayout}
                    >
                      {marketChartWidgets.map((widget, index) => (
                        <section
                          className="dashboard-screen-panel market-chart-panel"
                          data-panel-index={index}
                          key={`market-chart-${widget.id}`}
                          aria-label={`Market chart ${index + 1}`}
                        >
                          {renderWidget(widget, false)}
                        </section>
                      ))}
                    </div>
                    {marketNewsWidget && (
                      <div className="dashboard-screen-panels market-news-panel">
                        <section
                          className="dashboard-screen-panel"
                          data-panel-index={marketChartLayout}
                          key={marketNewsWidget.id}
                          aria-label={WIDGET_LABELS[marketNewsWidget.type]}
                        >
                          {renderWidget(marketNewsWidget, false)}
                        </section>
                      </div>
                    )}
                  </>
                ) : (
                  <div className="dashboard-screen-panels">
                    {screenWidgets.map((widget, index) => (
                      <section
                        className="dashboard-screen-panel"
                        data-panel-index={index}
                        key={`${selectedScreenTheme}-${widget.id}`}
                        aria-label={WIDGET_LABELS[widget.type]}
                      >
                        {renderWidget(widget, false)}
                      </section>
                    ))}
                  </div>
                )}
              </div>
            </section>
          </>
        ) : (
          dashboardWidgets.map((widget) => (
            <Fragment key={widget.id}>
              {renderWidget(
                widget,
                true,
                displayWidgetLayout.find((item) => item.id === widget.id) ??
                  widget,
              )}
            </Fragment>
          ))
        )}
        {!singleWidgetView && resizePreview && (
          <div
            className="dashboard-resize-preview"
            aria-hidden="true"
            style={{
              gridColumn: resizePreview.x + 1 + ' / span ' + resizePreview.w,
              gridRow: resizePreview.y + 1 + ' / span ' + resizePreview.h,
            }}
          />
        )}
        <div
          ref={dropPreviewRef}
          className="dashboard-drop-preview"
          aria-hidden="true"
          style={{ display: 'none' }}
        />
        {dashboardWidgets.length === 0 && (
          <div className="dashboard-empty-state">
            <strong>Your dashboard is empty</strong>
            <span>Open Widgets to add a panel.</span>
          </div>
        )}
      </div>
      {layoutRenameOpen &&
        createPortal(
          <div
            className="workspace-rename-backdrop"
            role="presentation"
            onMouseDown={(event) => {
              if (event.target === event.currentTarget)
                setLayoutRenameOpen(false);
            }}
          >
            <section
              className="workspace-rename-dialog"
              role="dialog"
              aria-modal="true"
              aria-labelledby="workspace-rename-title"
            >
              <h2 id="workspace-rename-title">Rename workspace layout</h2>
              <form
                onSubmit={(event) => {
                  event.preventDefault();
                  renameLayout();
                }}
              >
                <label htmlFor="workspace-rename-input">Layout name</label>
                <input
                  id="workspace-rename-input"
                  autoFocus
                  value={layoutNameInput}
                  onChange={(event) => setLayoutNameInput(event.target.value)}
                />
                <div className="workspace-rename-actions">
                  <button
                    type="button"
                    onClick={() => setLayoutRenameOpen(false)}
                  >
                    Cancel
                  </button>
                  <button type="submit" disabled={!layoutNameInput.trim()}>
                    Rename
                  </button>
                </div>
              </form>
            </section>
          </div>,
          document.body,
        )}
    </>
  );
}
