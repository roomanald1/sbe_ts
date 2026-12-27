import assert from 'node:assert/strict';
import test from 'node:test';
import {
  dashboardScreenUrl,
  decisionStrategySelection,
  decisionStrategyUrl,
} from './strategy_route';

test('leaving the Decision Funnel clears its strategy population filter', () => {
  const url = dashboardScreenUrl(
    'http://localhost:5174/?screen=decisions&source=qepr&strategy=DAY001&x=1',
    'orders',
  );
  assert.equal(url.searchParams.get('screen'), 'orders');
  assert.equal(url.searchParams.has('source'), false);
  assert.equal(url.searchParams.has('strategy'), false);
  assert.equal(url.searchParams.get('x'), '1');
});

test('strategy deep links preserve the exact source and candidate identity', () => {
  const url = decisionStrategyUrl(
    'http://localhost:5174/?screen=strategies',
    'qepr:DAY001',
  );
  assert.equal(url.searchParams.get('screen'), 'decisions');
  assert.equal(url.searchParams.get('source'), 'qepr');
  assert.equal(url.searchParams.get('strategy'), 'DAY001');
  assert.equal(decisionStrategySelection(url.search), 'qepr:DAY001');
});

test('all live strategies remains a distinct, refreshable source selection', () => {
  const url = decisionStrategyUrl(
    'http://localhost:5174/?screen=decisions&strategy=DAY001&source=qepr',
    'live:*',
  );
  assert.equal(url.searchParams.get('source'), 'live');
  assert.equal(url.searchParams.has('strategy'), false);
  assert.equal(decisionStrategySelection(url.search), 'live:*');
});

test('all recorded populations clears stale source and identity filters', () => {
  const url = decisionStrategyUrl(
    'http://localhost:5174/?source=qepr&strategy=DAY001',
    '',
  );
  assert.equal(url.searchParams.has('source'), false);
  assert.equal(url.searchParams.has('strategy'), false);
  assert.equal(decisionStrategySelection(url.search), '');
});
