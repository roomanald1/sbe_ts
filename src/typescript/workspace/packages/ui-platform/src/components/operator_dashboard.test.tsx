import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { CompactTable } from './compact_operator.tsx';
import {
  OperatorMetricStrip,
  OperatorPanel,
  OperatorStatus,
  OperatorTabBar,
} from './operator_dashboard.tsx';

describe('shared operator dashboard components', () => {
  it('renders the labelled compact table inside a non-scrolling structural wrapper', () => {
    const html = renderToStaticMarkup(
      createElement(CompactTable, {
        label: 'Open positions',
        children: createElement(
          'tbody',
          null,
          createElement('tr', null, createElement('td', null, 'BTC-USD')),
        ),
      }),
    );

    assert.match(html, /class="operator-compact-table-scroll"/);
    assert.match(
      html,
      /<table class="operator-compact-table" aria-label="Open positions">/,
    );
    assert.match(html, /<td>BTC-USD<\/td>/);
    assert.doesNotMatch(html, /overflow:/);
  });

  it('places context and state directly in the scroll body without header framing', () => {
    const html = renderToStaticMarkup(
      createElement(OperatorPanel, {
        context: 'All exchanges',
        status: createElement(OperatorStatus, {
          tone: 'positive',
          children: 'Reconciled',
        }),
        footer: 'Last checked 12s ago',
        children: createElement('p', null, 'No verified intervals available'),
      }),
    );

    assert.doesNotMatch(
      html,
      /operator-panel__header|operator-panel__title|operator-panel__context/,
    );
    assert.match(html, /class="operator-panel__body"[^>]*>All exchanges/);
    assert.match(html, /All exchanges/);
    assert.match(html, /data-tone="positive"/);
    assert.match(html, /No verified intervals available/);
    assert.match(html, /Last checked 12s ago/);
  });

  it('allows a nested panel to flow content into its outer scroll owner', () => {
    const html = renderToStaticMarkup(
      createElement(OperatorPanel, {
        bodyScrollable: false,
        children: createElement('p', null, 'Scrollable by the parent'),
      }),
    );
    assert.match(html, /operator-panel--flow-body/);
    assert.match(html, /operator-panel__body operator-panel__body--flow/);
  });

  it('keeps metric labels and caller-provided unavailable values explicit', () => {
    const html = renderToStaticMarkup(
      createElement(OperatorMetricStrip, {
        label: 'Execution summary',
        metrics: [
          { label: 'Filled', value: 0 },
          { label: 'Average fill', value: 'N/A', detail: 'No settled fills' },
        ],
      }),
    );

    assert.match(html, /aria-label="Execution summary"/);
    assert.match(html, /<dt[^>]*>Filled<\/dt><dd[^>]*>0<\/dd>/);
    assert.match(html, /<dt[^>]*>Average fill<\/dt><dd[^>]*>N\/A<\/dd>/);
    assert.match(html, /No settled fills/);
    assert.doesNotMatch(html, />undefined</);
  });

  it('exposes status tone while retaining readable status text', () => {
    const html = renderToStaticMarkup(
      createElement(OperatorStatus, {
        tone: 'warning',
        label: 'Evidence state',
        children: 'Incomplete',
      }),
    );

    assert.match(html, /role="status"/);
    assert.match(html, /aria-label="Evidence state"/);
    assert.match(html, /data-tone="warning"/);
    assert.match(html, /Incomplete/);
  });

  it('renders controlled tab selection without selecting disabled views', () => {
    const html = renderToStaticMarkup(
      createElement(OperatorTabBar, {
        label: 'Execution views',
        tabs: [
          { id: 'summary', label: 'Summary' },
          { id: 'path', label: 'Market path', disabled: true },
        ],
        selectedId: 'summary',
        onSelect: () => assert.fail('SSR must not trigger selection'),
      }),
    );

    assert.match(html, /aria-label="Execution views"/);
    assert.match(html, /aria-pressed="true"[^>]*>Summary/);
    assert.match(html, /disabled=""[^>]*>Market path/);
  });
});
