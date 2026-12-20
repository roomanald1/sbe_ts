import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { DashboardWidget } from '@workspace/ui-platform';
import { DashboardViewNavigation } from './DashboardViewNavigation';
import type { DashboardWidgetType } from '../dashboard/widget_catalog';

const widgets = [
  { id: 'controls', type: 'auto-trader' },
  { id: 'decisions', type: 'auto-trader-diagnostics' },
  { id: 'scouts', type: 'auto-trader-scout-positions' },
] as DashboardWidget<DashboardWidgetType>[];

describe('DashboardViewNavigation', () => {
  it('keeps the active widget identified in desktop and compact navigation', () => {
    const html = renderToStaticMarkup(
      createElement(DashboardViewNavigation, {
        widgets,
        selectedWidgetId: 'decisions',
        onChoose: () => undefined,
      }),
    );

    assert.match(html, /aria-label="Dashboard views"/);
    assert.match(html, /aria-current="page"[^>]*title="Decision Funnel"/);
    assert.match(html, /aria-label="Choose dashboard widget"/);
    assert.match(html, /<option value="decisions" selected="">Decision Funnel/);
    assert.match(html, /Controls &amp; Safety/);
    assert.match(html, /Scout outcomes/);
  });
});
