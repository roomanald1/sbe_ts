import { useEffect, useState } from 'react';
import {
  DASHBOARD_SCREEN_DEFINITIONS,
  type DashboardScreenTheme,
} from '../dashboard/screen_visual_theme';
import {
  preloadDashboardScreen,
  preloadDashboardWidget,
} from '../dashboard/preload';
import { UI_READ_CACHE_EVENT } from '../ui_read_api';

type CachedReadState = {
  path: string;
  cachedAt: number;
  refreshFailed: boolean;
};

type Props = {
  selectedTheme: DashboardScreenTheme;
  onChoose: (theme: DashboardScreenTheme) => void;
};

/** Full navigation on roomier layouts; compact selector avoids a multi-row menu. */
export function DashboardViewNavigation({ selectedTheme, onChoose }: Props) {
  const [cachedReads, setCachedReads] = useState<CachedReadState[]>([]);
  const [expanded, setExpanded] = useState(false);

  const icons: Record<DashboardScreenTheme, string> = {
    overview: 'M3 13h8V3H3v10Zm10 8h8V11h-8v10ZM3 21h8v-6H3v6Zm10-12h8V3h-8v6Z',
    decisions:
      'M6 4a2 2 0 1 0 0 4 2 2 0 0 0 0-4Zm12 12a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM6 8v4a4 4 0 0 0 4 4h6',
    market: 'M3 3v18h18M7 14l4-4 4 3 6-7',
    strategies: 'm12 3 9 5-9 5-9-5 9-5Zm-9 9 9 5 9-5M3 16l9 5 9-5',
    portfolio: 'M3 7h18v14H3zM8 7V4h8v3M3 12h18M10 12v2h4v-2',
    allocation: 'M12 3v9h9A9 9 0 1 1 12 3Zm4 0a9 9 0 0 1 5 5h-5V3Z',
    orders: 'M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01',
    history: 'M3 12a9 9 0 1 0 2.6-6.4L3 8m0-5v5h5m4-1v5l3 2',
    learning:
      'M12 18V5m0 0C8 1 3 4 4 9c.5 2.5 3 3 5 2m3-6c4-4 9-1 8 4-.5 2.5-3 3-5 2m-3 7c-3-1-5-3-5-6m5 6c3-1 5-3 5-6',
    scouts: 'M2 10h8v5H2zM14 10h8v5h-8zM10 12.5h4M6 10V7h2l2 3m8 0V7h-2l-2 3',
  };
  const compactLabels: Record<DashboardScreenTheme, string> = {
    overview: 'Home',
    decisions: 'Decide',
    market: 'Market',
    strategies: 'Strat',
    portfolio: 'Trade',
    allocation: 'Alloc',
    orders: 'Orders',
    history: 'History',
    learning: 'Learn',
    scouts: 'Scouts',
  };

  useEffect(() => {
    const onCacheState = (event: Event) => {
      const detail = (
        event as CustomEvent<{
          path: string;
          state: 'stale' | 'fresh' | 'refresh-failed';
          cachedAt?: number;
        }>
      ).detail;
      if (detail.state === 'fresh') {
        setCachedReads((current) =>
          current.filter((read) => read.path !== detail.path),
        );
        return;
      }
      setCachedReads((current) => {
        const existing = current.find((read) => read.path === detail.path);
        const next = {
          path: detail.path,
          cachedAt: detail.cachedAt ?? existing?.cachedAt ?? Date.now(),
          refreshFailed: detail.state === 'refresh-failed',
        };
        return existing
          ? current.map((read) => (read.path === detail.path ? next : read))
          : [...current, next];
      });
    };
    window.addEventListener(UI_READ_CACHE_EVENT, onCacheState);
    return () => window.removeEventListener(UI_READ_CACHE_EVENT, onCacheState);
  }, []);

  useEffect(() => {
    const commonScreens: DashboardScreenTheme[] = [
      'overview',
      'strategies',
      'orders',
      'decisions',
      'learning',
    ];
    const preloaders: (() => Promise<unknown>)[] = [
      ...commonScreens.map((theme) => () => preloadDashboardScreen(theme)),
      () => preloadDashboardWidget('auto-trader'),
    ];
    let next = 0;
    let idleHandle: number | undefined;
    let timeoutHandle: ReturnType<typeof setTimeout> | undefined;
    let disposed = false;
    const scheduleNext = () => {
      if (disposed || next >= preloaders.length) return;
      const loadOne = () => {
        const preload = preloaders[next++];
        void preload().finally(scheduleNext);
      };
      if ('requestIdleCallback' in window) {
        idleHandle = window.requestIdleCallback(loadOne, { timeout: 1_500 });
      } else {
        timeoutHandle = setTimeout(loadOne, 800);
      }
    };
    scheduleNext();
    return () => {
      disposed = true;
      if (idleHandle !== undefined && 'cancelIdleCallback' in window)
        window.cancelIdleCallback(idleHandle);
      if (timeoutHandle !== undefined) clearTimeout(timeoutHandle);
    };
  }, []);

  return (
    <>
      <nav
        className="dashboard-view-menu"
        aria-label="Dashboard views"
        data-screen-theme={selectedTheme}
        data-collapsed={!expanded}
      >
        <button
          type="button"
          className="dashboard-nav-collapse-toggle"
          aria-label={expanded ? 'Collapse navigation' : 'Expand navigation'}
          aria-expanded={expanded}
          title={expanded ? 'Collapse navigation' : 'Expand navigation'}
          onClick={() => setExpanded((current) => !current)}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d={expanded ? 'm15 18-6-6 6-6' : 'm9 18 6-6-6-6'} />
          </svg>
          <span>{expanded ? 'Collapse' : 'Menu'}</span>
        </button>
        {DASHBOARD_SCREEN_DEFINITIONS.map((screen) => {
          return (
            <button
              type="button"
              key={screen.theme}
              className="dashboard-view-menu-item"
              data-screen-theme={screen.theme}
              aria-label={screen.label}
              aria-current={selectedTheme === screen.theme ? 'page' : undefined}
              title={screen.label}
              onMouseEnter={() =>
                void preloadDashboardScreen(screen.theme, { includeData: true })
              }
              onFocus={() =>
                void preloadDashboardScreen(screen.theme, { includeData: true })
              }
              onClick={() => onChoose(screen.theme)}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d={icons[screen.theme]} />
              </svg>
              <span className="dashboard-view-menu-label">{screen.label}</span>
              <span
                className="dashboard-view-menu-compact-label"
                aria-hidden="true"
              >
                {compactLabels[screen.theme]}
              </span>
            </button>
          );
        })}
      </nav>
      {cachedReads.length > 0 && (
        <p className="dashboard-cache-notice" role="status">
          Cached analytical data as of{' '}
          {new Date(
            Math.min(...cachedReads.map((read) => read.cachedAt)),
          ).toLocaleTimeString()}
          {cachedReads.some((read) => read.refreshFailed)
            ? ' · refresh unavailable'
            : ' · refreshing'}
        </p>
      )}
      <label className="dashboard-view-select-wrap">
        <span>View</span>
        <select
          aria-label="Choose dashboard screen"
          className="dashboard-view-select"
          value={selectedTheme}
          onChange={(event) =>
            onChoose(event.target.value as DashboardScreenTheme)
          }
        >
          {DASHBOARD_SCREEN_DEFINITIONS.map((screen) => (
            <option key={screen.theme} value={screen.theme}>
              {screen.label}
            </option>
          ))}
        </select>
      </label>
    </>
  );
}
