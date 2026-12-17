import assert from 'node:assert/strict';
import test from 'node:test';
import { BehaviorSubject } from 'rxjs';
import {
  AutoTraderExcursionsModel,
  EXCURSION_EVIDENCE_NOTICE,
  excursionPanelStatus,
} from './AutoTraderExcursionsModel';
import type { AutoTraderOutcome } from './AutoTraderOutcomesModel';

const row = (id: string, extra: Partial<AutoTraderOutcome> = {}) =>
  ({
    rowId: id,
    tradeId: id,
    strategy: 'momentum',
    source: 'strict',
    status: 'Closed',
    closedAt: Date.now(),
    ...extra,
  }) as AutoTraderOutcome;

function fixture(rows: AutoTraderOutcome[]) {
  const state$ = new BehaviorSubject({
    loading: false,
    rows,
    closedLedgerRows: [] as AutoTraderOutcome[],
  });
  let starts = 0;
  let stops = 0;
  const source = {
    state$,
    start: () => {
      starts++;
    },
    stop: () => {
      stops++;
    },
  };
  return { state$, source: source as never, counts: () => [starts, stops] };
}

test('discloses the evidence limits of the actual-trade analytics dashboard', () => {
  assert.match(EXCURSION_EVIDENCE_NOTICE, /non-empirical/);
  assert.match(EXCURSION_EVIDENCE_NOTICE, /profitability/);
  assert.match(excursionPanelStatus('sensitivity', 3, 1, 0), /are provided/);
  assert.match(
    excursionPanelStatus('continuation', 3, 1, 0),
    /no post-exit observation/,
  );
  assert.equal(
    excursionPanelStatus('overview', 0, 0, 0),
    'No records match the selected filters.',
  );
});

test('keeps reported actual-trade excursion values visible without certifying incomplete evidence', () => {
  const complete = row('complete', {
    grossMfePercent: 1.2,
    grossMaePercent: -0.4,
    lifetimeExcursionEvidence: { complete: true, eventMetricsComplete: true },
  });
  const incomplete = row('partial', {
    grossMfePercent: 0.7,
    grossMaePercent: -0.8,
    lifetimeExcursionEvidence: {
      complete: false,
      eventMetricsComplete: false,
      missingReasons: ['source_gap'],
    },
  });
  const f = fixture([complete, incomplete]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  const state = model.state$.value;
  assert.equal(state.sourceCount, 2);
  assert.equal(state.completeExcursionCount, 1);
  assert.equal(state.incompleteExcursionCount, 1);
  assert.equal(
    state.trades.find((trade) => trade.id === 'partial')?.grossMfePercent,
    0.7,
  );
  assert.equal(
    state.trades.find((trade) => trade.id === 'partial')
      ?.excursionEvidenceComplete,
    false,
  );
  model.stop();
  assert.deepEqual(f.counts(), [1, 1]);
});

test('filters actual-trade analytics by source, range and strategy and clears stale selection', () => {
  const f = fixture([
    row('recent', {
      strategy: 'momentum',
      source: 'strict',
      closedAt: Date.now(),
    }),
    row('scout', {
      strategy: 'breakout',
      source: 'scout',
      scout: true,
      closedAt: Date.now(),
    }),
    row('old', { strategy: 'momentum', closedAt: 1 }),
  ]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  model.selectTrade('recent');
  model.setSource('scouts');
  assert.deepEqual(
    model.state$.value.trades.map((trade) => trade.id),
    ['scout'],
  );
  assert.equal(model.state$.value.selectedTradeId, undefined);
  model.setSource('all');
  model.setRange('all');
  model.setStrategy('momentum');
  assert.deepEqual(model.state$.value.trades.map((trade) => trade.id).sort(), [
    'old',
    'recent',
  ]);
  model.stop();
});

test('updates projected rows when the outcomes source changes', () => {
  const f = fixture([row('first')]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  f.state$.next({
    loading: false,
    rows: [row('second')],
    closedLedgerRows: [],
  });
  assert.deepEqual(
    model.state$.value.trades.map((trade) => trade.id),
    ['second'],
  );
  model.stop();
});
