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
      >
        {DASHBOARD_SCREEN_DEFINITIONS.map((screen) => {
          return (
            <button
              type="button"
              key={screen.theme}
              className="dashboard-view-menu-item"
              data-screen-theme={screen.theme}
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
              {screen.label}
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
