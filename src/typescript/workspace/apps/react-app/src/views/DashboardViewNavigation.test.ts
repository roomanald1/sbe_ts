import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { DashboardViewNavigation } from './DashboardViewNavigation';
import {
  DASHBOARD_SCREEN_DEFINITIONS,
  getDashboardScreenTheme,
} from '../dashboard/screen_visual_theme';

describe('DashboardViewNavigation', () => {
  it('keeps the active screen identified in desktop and compact navigation', () => {
    const html = renderToStaticMarkup(
      createElement(DashboardViewNavigation, {
        selectedTheme: 'decisions',
        onChoose: () => undefined,
      }),
    );

    assert.match(html, /aria-label="Dashboard views"/);
    assert.match(html, /data-screen-theme="decisions"/);
    assert.match(html, /aria-current="page"[^>]*title="Decision Funnel"/);
    assert.match(html, /aria-label="Choose dashboard screen"/);
    assert.match(html, /<option value="decisions" selected="">Decision Funnel/);
    assert.match(html, /Overview/);
    assert.match(html, /Market &amp; Insights/);
    assert.match(html, /Scouts/);
  });

  it('always exposes the eight approved single-widget screen destinations', () => {
    const html = renderToStaticMarkup(
      createElement(DashboardViewNavigation, {
        selectedTheme: 'overview',
        onChoose: () => undefined,
      }),
    );
    for (const screen of DASHBOARD_SCREEN_DEFINITIONS) {
      assert.match(html, new RegExp(`data-screen-theme="${screen.theme}"`));
      assert.ok(html.includes(screen.label.replaceAll('&', '&amp;')));
    }
    assert.equal(DASHBOARD_SCREEN_DEFINITIONS.length, 8);
  });

  it('covers the eight approved screen palette families with real widgets', () => {
    for (const screen of DASHBOARD_SCREEN_DEFINITIONS)
      assert.equal(
        getDashboardScreenTheme(screen.primaryWidgetType),
        screen.theme,
      );
  });
});
