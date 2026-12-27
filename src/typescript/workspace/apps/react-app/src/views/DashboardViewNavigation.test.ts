import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { DashboardWidget } from '@workspace/ui-platform';
import { DashboardViewNavigation } from './DashboardViewNavigation';
import {
  DASHBOARD_SCREEN_DEFINITIONS,
  getDashboardScreenTheme,
  resolveDashboardScreenWidgets,
} from '../dashboard/screen_visual_theme';
import type { DashboardWidgetType } from '../dashboard/widget_catalog';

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

  it('always exposes the approved single-widget screen destinations', () => {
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
    assert.equal(DASHBOARD_SCREEN_DEFINITIONS.length, 10);
    assert.match(html, /Orders &amp; Positions/);
    assert.match(html, /Capital Allocation/);
  });

  it('covers the approved screen palette families with real widgets', () => {
    for (const screen of DASHBOARD_SCREEN_DEFINITIONS) {
      assert.ok(screen.widgets.length > 0);
    }
    assert.deepEqual(
      new Set(DASHBOARD_SCREEN_DEFINITIONS.map((screen) => screen.theme)),
      new Set([
        'overview',
        'decisions',
        'market',
        'strategies',
        'portfolio',
        'allocation',
        'orders',
        'history',
        'learning',
        'scouts',
      ]),
    );
    assert.equal(
      getDashboardScreenTheme('auto-trader-diagnostics'),
      'decisions',
    );
    assert.equal(getDashboardScreenTheme('orders-positions'), 'orders');
  });

  it('composes each screen from its requested real widget types without mutating saved layouts', () => {
    const saved = [
      {
        id: 'saved-orders',
        type: 'orders-positions',
        symbol: '',
        x: 1,
        y: 2,
        w: 12,
        h: 12,
        collapsed: false,
      },
    ] as DashboardWidget<DashboardWidgetType>[];
    const before = structuredClone(saved);
    const portfolio = resolveDashboardScreenWidgets('portfolio', saved);
    assert.deepEqual(
      portfolio.map((widget) => widget.type),
      ['portfolio-reconciliation'],
    );
    const resolved = resolveDashboardScreenWidgets('allocation', saved);

    assert.deepEqual(saved, before);
    assert.deepEqual(
      resolved.map((widget) => widget.type),
      ['capital-allocation'],
    );
    const orders = resolveDashboardScreenWidgets('orders', saved);
    assert.deepEqual(
      orders.map((widget) => widget.type),
      ['orders-positions'],
    );
    assert.equal(orders[0], saved[0]);
    assert.equal(resolved[0].id, 'single-screen-allocation-capital-allocation');
  });
});
