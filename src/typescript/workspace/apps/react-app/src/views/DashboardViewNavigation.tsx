import {
  DASHBOARD_SCREEN_DEFINITIONS,
  type DashboardScreenTheme,
} from '../dashboard/screen_visual_theme';

type Props = {
  selectedTheme: DashboardScreenTheme;
  onChoose: (theme: DashboardScreenTheme) => void;
};

/** Full navigation on roomier layouts; compact selector avoids a multi-row menu. */
export function DashboardViewNavigation({ selectedTheme, onChoose }: Props) {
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
              onClick={() => onChoose(screen.theme)}
            >
              {screen.label}
            </button>
          );
        })}
      </nav>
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
