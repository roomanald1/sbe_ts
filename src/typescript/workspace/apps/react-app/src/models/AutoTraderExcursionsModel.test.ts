import assert from 'node:assert/strict';
import test from 'node:test';
import { BehaviorSubject } from 'rxjs';
import {
  EXCURSION_PATH_PAGE_SIZE,
  AutoTraderExcursionsModel,
  EXCURSION_EVIDENCE_NOTICE,
  excursionPanelStatus,
  parseTradePricePathPage,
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

test('discloses surfaced records are non-empirical and bars performance or promotion claims', () => {
  assert.match(EXCURSION_EVIDENCE_NOTICE, /non-empirical/);
  assert.match(
    EXCURSION_EVIDENCE_NOTICE,
    /natural-lifecycle, profitability, Learning, or promotion/,
  );
});

test('each research panel reports its own evidence limits without synthetic results', () => {
  assert.match(
    excursionPanelStatus('continuation', 24, 0, 0),
    /no post-exit observation/,
  );
  assert.match(
    excursionPanelStatus('transitions', 24, 0, 0),
    /complete-window denominators/,
  );
  assert.match(
    excursionPanelStatus('sensitivity', 24, 0, 0),
    /no replay-backed/,
  );
  assert.match(
    excursionPanelStatus('replay', 24, 0, 0),
    /no complete executable paths/,
  );
  assert.equal(
    excursionPanelStatus('overview', 0, 0, 0),
    'No records match the selected filters.',
  );
});

function fixture(rows: AutoTraderOutcome[]) {
  const state$ = new BehaviorSubject<{
    loading: boolean;
    error?: string;
    rows: AutoTraderOutcome[];
    closedLedgerRows: AutoTraderOutcome[];
  }>({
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

test('projects source-backed complete paths and leaves incomplete metrics unavailable', () => {
  const complete = row('complete', {
    executablePricePathEvidence: {
      complete: true,
      grossExecutableMfePercent: 1.2,
      grossExecutableMaePercent: -0.4,
    },
    initialRiskEvidence: {
      eligibleForRMultiple: true,
      quoteAmount: 20,
    } as never,
  });
  const incomplete = row('partial', {
    executablePricePathEvidence: {
      complete: false,
      grossExecutableMfePercent: 9,
    },
  });
  const f = fixture([complete, incomplete]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  assert.equal(model.state$.value.sourceCount, 2);
  assert.equal(model.state$.value.eligiblePathCount, 1);
  assert.equal(
    model.state$.value.trades.find((t) => t.id === 'partial')?.grossMfePercent,
    undefined,
  );
  model.stop();
  assert.deepEqual(f.counts(), [1, 1]);
});

test('classifies incomplete path records only from source-provided coverage', () => {
  const reported = row('reported', {
    executablePricePathEvidence: {
      complete: false,
      missingCoverage: ['pre-entry boundary missing', 'sampling gap'],
    },
  });
  const unspecified = row('unspecified', {
    executablePricePathEvidence: { complete: false },
  });
  const absent = row('absent');
  const f = fixture([reported, unspecified, absent]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  assert.deepEqual(
    model.state$.value.trades.map((trade) => trade.incompletePathReason),
    [
      'pre-entry boundary missing, sampling gap',
      'Source reports an incomplete path without a specific reason.',
      'No executable path evidence was returned for this record.',
    ],
  );
  assert.equal(
    model.state$.value.trades.find((trade) => trade.id === 'absent')
      ?.acquisitionSnapshotFreshness.status,
    'unavailable',
  );
  model.stop();
});

test('marks retained path snapshots stale after age or refresh failure and clears on a fresh read', () => {
  let nowMs = 20_000;
  const open = row('open-btc', {
    status: 'Open',
    closedAt: undefined,
    executablePricePathEvidence: {
      complete: false,
      missingCoverage: ['legacy_history_truncated'],
    },
    openPathAcquisitionProgress: {
      totalSampleCount: 4_643,
      durableReadAtMs: 10_000,
      replayEligibilityStatus: 'ineligible_coarse_sampling',
    },
  });
  const f = fixture([open]);
  const model = new AutoTraderExcursionsModel(f.source, undefined, () => nowMs);
  model.start();

  assert.equal(
    model.state$.value.trades[0]?.acquisitionSnapshotFreshness.status,
    'fresh',
  );
  f.state$.next({
    loading: false,
    error: 'Could not close BTC-USDT',
    rows: [open],
    closedLedgerRows: [],
  });
  assert.equal(
    model.state$.value.trades[0]?.acquisitionSnapshotFreshness.status,
    'fresh',
  );
  nowMs = 30_001;
  model.refreshClock();
  const stale = model.state$.value.trades[0];
  assert.equal(stale?.acquisitionSnapshotFreshness.status, 'stale');
  assert.equal(stale?.acquisitionSnapshotFreshness.ageMs, 20_001);
  assert.equal(stale?.executablePathComplete, false);
  assert.equal(stale?.openPathAcquisitionProgress?.totalSampleCount, 4_643);
  assert.equal(
    stale?.openPathAcquisitionProgress?.replayEligibilityStatus,
    'ineligible_coarse_sampling',
  );
  assert.equal(model.state$.value.eligiblePathCount, 0);
  assert.equal(model.state$.value.incompletePathCount, 1);

  f.state$.next({
    loading: false,
    error: 'AutoTrader positions or closed trade audit are unavailable.',
    rows: [open],
    closedLedgerRows: [],
  });
  assert.equal(
    model.state$.value.trades[0]?.acquisitionSnapshotFreshness.status,
    'stale',
  );
  assert.equal(
    model.state$.value.trades[0]?.acquisitionSnapshotFreshness.error,
    'AutoTrader positions or closed trade audit are unavailable.',
  );

  const refreshed = {
    ...open,
    openPathAcquisitionProgress: {
      ...open.openPathAcquisitionProgress!,
      durableReadAtMs: 30_001,
      totalSampleCount: 4_648,
    },
  };
  f.state$.next({
    loading: false,
    rows: [refreshed],
    closedLedgerRows: [],
  });
  const current = model.state$.value.trades[0];
  assert.equal(current?.acquisitionSnapshotFreshness.status, 'fresh');
  assert.equal(current?.acquisitionSnapshotFreshness.ageMs, 0);
  assert.equal(current?.openPathAcquisitionProgress?.totalSampleCount, 4_648);
  assert.equal(current?.executablePathComplete, false);
  assert.equal(model.state$.value.eligiblePathCount, 0);
  assert.equal(model.state$.value.incompletePathCount, 1);
  model.stop();
});

test('orders threshold crossing events chronologically without changing source values', () => {
  const trade = row('crossings', {
    executablePricePathEvidence: {
      complete: false,
      thresholdCrossingEvidenceStatus: 'observed_with_unverified_fee_schedule',
      thresholdCrossings: [
        { thresholdType: 'take_profit', timestampMs: 2_000 },
        { thresholdType: 'stop_loss', timestampMs: 1_000 },
      ],
    },
  });
  const f = fixture([trade]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  const projected = model.state$.value.trades[0];
  assert.ok(projected);
  assert.deepEqual(
    projected.thresholdCrossings.map((crossing) => crossing.timestampMs),
    [1_000, 2_000],
  );
  assert.equal(
    projected.thresholdCrossingEvidenceStatus,
    'observed_with_unverified_fee_schedule',
  );
  model.stop();
});

function pathPayload(
  tradeId: string,
  samples: Array<{ cursor: number; timestamp: number }>,
  hasMore = false,
) {
  const last = samples.at(-1);
  return {
    schema_version: 1,
    trade_id: tradeId,
    coverage_status: 'incomplete',
    history_complete: false,
    total_sample_count: 3,
    segments: [
      {
        path_epoch: 'path-epoch-1',
        first_sequence: 1,
        last_sequence: 3,
        sample_count: 3,
        first_timestamp_ms: 1_000,
        last_timestamp_ms: 3_000,
        maximum_gap_ms: 1_000,
        complete: false,
        missing_reasons: ['post_exit_window_pending'],
      },
    ],
    missing_reasons: ['post_exit_window_pending'],
    samples: samples.map(({ cursor, timestamp }, index) => ({
      cursor,
      path_epoch: 'path-epoch-1',
      sequence: index + cursor,
      timestamp_ms: timestamp,
      sample: {
        timestamp,
        bid: 99 + index,
        ask: 101 + index,
        sequence: index + cursor,
        epoch: 'path-epoch-1',
        source_fresh: true,
        quote_source_system: 'paper_exchange.market_data_cache',
        quote_source_epoch: 'pex-epoch-1',
        quote_source_cursor: cursor + 100,
        quote_source_record_id: `quote-${cursor}`,
      },
    })),
    next_timestamp_ms: hasMore ? last?.timestamp : null,
    next_cursor: hasMore ? last?.cursor : null,
    has_more: hasMore,
  };
}

test('parses canonical chronological path samples and keeps incomplete history incomplete', () => {
  const parsed = parseTradePricePathPage(
    pathPayload('trade-1', [{ cursor: 1, timestamp: 1_000 }], true),
    'trade-1',
  );
  assert.ok(parsed);
  assert.equal(parsed.historyComplete, false);
  assert.deepEqual(parsed.missingReasons, ['post_exit_window_pending']);
  assert.equal(parsed.samples[0].quoteSourceRecordId, 'quote-1');
  assert.equal(parsed.samples[0].timestampMs, 1_000);
  assert.equal(
    parseTradePricePathPage(pathPayload('other', [], false), 'trade-1'),
    null,
  );
});

test('keeps lifetime excursion completeness separate from horizon coverage', () => {
  const payload = {
    schema_version: 1,
    trade_id: 'lifetime-trade',
    coverage_status: 'complete',
    history_complete: true,
    total_sample_count: 23_483,
    segments: [
      {
        path_epoch: 'path-epoch-1',
        first_timestamp_ms: 1_000,
        last_timestamp_ms: 1_296_000_000,
        sample_count: 23_483,
        maximum_gap_ms: 60_000,
        complete: true,
        missing_reasons: [],
      },
    ],
    missing_reasons: [],
    samples: [],
    has_more: false,
    capture_policy: {
      fine_interval_ms: 1_000,
      fine_window_ms: 1_800_000,
      coarse_interval_ms: 60_000,
      coarse_after_ms: 1_800_000,
      event_driven_extrema: true,
      event_driven_threshold_crossings: true,
    },
    lifetime_excursion_evidence: {
      gross_mfe_percent: 2.4,
      gross_mae_percent: -1.1,
      event_sample_count: 9,
      event_maximum_gap_ms: 1_000,
      complete: true,
      threshold_crossings: [
        { threshold_type: 'take_profit', timestamp_ms: 2_000 },
        { threshold_type: 'stop_loss', timestamp_ms: 1_000 },
      ],
    },
    horizon_coverage: [
      {
        horizon: 'fine_0_30m',
        offset_start_ms: 0,
        offset_end_ms: 1_800_000,
        target_interval_ms: 1_000,
        sample_count: 1_800,
        maximum_observed_gap_ms: 1_000,
        complete: true,
        horizon_reached: true,
        missing_reasons: [],
      },
      {
        horizon: 'coarse_after_30m',
        offset_start_ms: 1_800_000,
        offset_end_ms: 1_296_000_000,
        target_interval_ms: 60_000,
        sample_count: 21_683,
        maximum_observed_gap_ms: 60_000,
        complete: true,
        horizon_reached: true,
        missing_reasons: [],
      },
    ],
  };
  const page = parseTradePricePathPage(payload, 'lifetime-trade');
  assert.ok(page);
  assert.equal(page.historyComplete, true);
  assert.equal(page.lifetimeExcursionEvidence?.complete, true);
  assert.equal(page.lifetimeExcursionEvidence?.grossMfePercent, 2.4);
  assert.equal(page.lifetimeExcursionEvidence?.grossMaePercent, -1.1);
  assert.deepEqual(
    page.lifetimeExcursionEvidence?.thresholdCrossings.map(
      (crossing) => crossing.timestampMs,
    ),
    [1_000, 2_000],
  );
  assert.equal(page.capturePolicy?.fineIntervalMs, 1_000);
  assert.equal(page.capturePolicy?.coarseIntervalMs, 60_000);
  assert.deepEqual(
    page.horizonCoverage?.map((horizon) => [
      horizon.segmentIndex,
      horizon.horizon,
      horizon.sampleCount,
      horizon.complete,
    ]),
    [
      [1, 'fine_0_30m', 1_800, true],
      [1, 'coarse_after_30m', 21_683, true],
    ],
  );
  assert.equal(page.totalSampleCount, 23_483);
  assert.equal(
    page.horizonCoverage?.[1]?.offsetEndMs,
    15 * 24 * 60 * 60 * 1_000,
  );
  const unknownEntry = parseTradePricePathPage(
    {
      ...payload,
      coverage_status: 'no_durable_path',
      history_complete: false,
      total_sample_count: 0,
      segments: [],
      samples: [],
      lifetime_excursion_evidence: {
        gross_mfe_percent: null,
        gross_mae_percent: null,
        event_sample_count: 0,
        event_maximum_gap_ms: null,
        complete: false,
        threshold_crossings: [],
        missing_reasons: ['lifetime_event_summary_unavailable'],
      },
      horizon_coverage: [
        {
          horizon: 'fine_0_30m',
          offset_start_ms: 0,
          offset_end_ms: 0,
          target_interval_ms: 1_000,
          sample_count: 0,
          maximum_observed_gap_ms: null,
          complete: false,
          horizon_reached: false,
          missing_reasons: ['entry_timestamp_unavailable'],
        },
      ],
    },
    'lifetime-trade',
  );
  assert.equal(unknownEntry?.lifetimeExcursionEvidence?.complete, false);
  assert.equal(unknownEntry?.horizonCoverage?.[0]?.offsetStartMs, undefined);
  assert.deepEqual(unknownEntry?.horizonCoverage?.[0]?.missingReasons, [
    'entry_timestamp_unavailable',
  ]);
  assert.equal(unknownEntry?.horizonCoverage?.[0]?.sampleCount, null);
  assert.equal(unknownEntry?.horizonCoverage?.[0]?.segmentIndex, 1);
});

test('loads and pages selected trade paths through the stable-ID endpoint', async () => {
  const requested: string[] = [];
  const sourceFixture = fixture([row('trade-1')]);
  const model = new AutoTraderExcursionsModel(
    sourceFixture.source,
    async (path) => {
      requested.push(path);
      const pageNumber = requested.length;
      return new Response(
        JSON.stringify(
          pageNumber === 1
            ? pathPayload('trade-1', [{ cursor: 1, timestamp: 1_000 }], true)
            : pathPayload('trade-1', [{ cursor: 2, timestamp: 2_000 }], false),
        ),
        { status: 200 },
      );
    },
  );
  model.start();
  model.showTradePath('trade-1');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(model.state$.value.pathPage?.samples.length, 1);
  assert.equal(model.state$.value.pathPage?.historyComplete, false);
  await model.loadMorePath();
  assert.equal(model.state$.value.pathPage?.samples.length, 2);
  assert.equal(model.state$.value.pathPage?.samples[1].timestampMs, 2_000);
  assert.equal(requested.length, 2);
  assert.match(requested[0], /trade_id=trade-1/);
  assert.match(requested[0], new RegExp(`limit=${EXCURSION_PATH_PAGE_SIZE}`));
  assert.match(requested[1], /after_timestamp_ms=1000/);
  assert.match(requested[1], /after_cursor=1/);
  model.stop();
});

test('ignores a late path response after selection changes', async () => {
  let releaseFirst: ((response: Response) => void) | undefined;
  const sourceFixture = fixture([row('trade-1'), row('trade-2')]);
  const model = new AutoTraderExcursionsModel(sourceFixture.source, (path) => {
    if (path.includes('trade_id=trade-1'))
      return new Promise((resolve) => {
        releaseFirst = resolve;
      });
    return Promise.resolve(
      new Response(
        JSON.stringify(
          pathPayload('trade-2', [{ cursor: 2, timestamp: 2_000 }]),
        ),
        { status: 200 },
      ),
    );
  });
  model.start();
  model.showTradePath('trade-1');
  model.selectTrade('trade-2');
  model.setView('replay');
  await new Promise((resolve) => setTimeout(resolve, 0));
  releaseFirst?.(
    new Response(
      JSON.stringify(pathPayload('trade-1', [{ cursor: 1, timestamp: 1_000 }])),
      { status: 200 },
    ),
  );
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(model.state$.value.pathPage?.tradeId, 'trade-2');
  model.stop();
});

test('keeps path selection, filters, and fetch state independent per instance', () => {
  const rows = [row('autotrader'), row('scout', { source: 'scout' })];
  const firstSource = fixture(rows);
  const secondSource = fixture(rows);
  let firstRequests = 0;
  let secondRequests = 0;
  const first = new AutoTraderExcursionsModel(firstSource.source, async () => {
    firstRequests++;
    return new Response(JSON.stringify(pathPayload('autotrader', [])));
  });
  const second = new AutoTraderExcursionsModel(
    secondSource.source,
    async () => {
      secondRequests++;
      return new Response(JSON.stringify(pathPayload('autotrader', [])));
    },
  );
  first.start();
  second.start();
  first.setSource('scouts');
  assert.deepEqual(
    first.state$.value.trades.map((trade) => trade.id),
    ['scout'],
  );
  assert.deepEqual(
    second.state$.value.trades.map((trade) => trade.id),
    ['autotrader', 'scout'],
  );
  first.selectTrade('scout');
  assert.equal(first.state$.value.selectedTradeId, 'scout');
  assert.equal(second.state$.value.selectedTradeId, undefined);
  assert.equal(firstRequests, 0);
  assert.equal(secondRequests, 0);
  first.stop();
  second.stop();
});

test('does not request a path from a presentation row ID when canonical trade ID is absent', () => {
  const f = fixture([row('legacy-row', { tradeId: undefined })]);
  let requests = 0;
  const model = new AutoTraderExcursionsModel(f.source, async () => {
    requests++;
    return new Response('{}');
  });
  model.start();
  model.showTradePath('legacy-row');
  assert.equal(requests, 0);
  assert.match(model.state$.value.pathError ?? '', /stable canonical trade ID/);
  model.stop();
});

test('filters by source, range and strategy, and clears stale selection', () => {
  const recent = row('recent');
  const old = row('old', { closedAt: Date.now() - 100 * 86_400_000 });
  const scout = row('scout', { source: 'scout', strategy: 'donchian' });
  const f = fixture([recent, old, scout]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  assert.deepEqual(model.state$.value.strategyOptions, [
    'donchian',
    'momentum',
  ]);
  model.selectTrade('old');
  model.setRange('30d');
  assert.deepEqual(model.state$.value.strategyOptions, [
    'donchian',
    'momentum',
  ]);
  assert.deepEqual(
    model.state$.value.trades.map((t) => t.id),
    ['recent', 'scout'],
  );
  assert.equal(model.state$.value.selectedTradeId, undefined);
  model.setSource('scouts');
  assert.deepEqual(model.state$.value.strategyOptions, ['donchian']);
  assert.deepEqual(
    model.state$.value.trades.map((t) => t.id),
    ['scout'],
  );
  model.setStrategy('missing');
  assert.equal(model.state$.value.sourceCount, 0);
  model.stop();
});

test('projects signal-managed barriers as absent and open exit reason as pending', () => {
  const open = row('btc-open', {
    strategy: 'risk-adjusted-monthly-momentum',
    status: 'Open',
    closedAt: undefined,
    exitControlMode: 'signal_managed',
    fallbackStopLossPercent: 0.5,
    fallbackTakeProfitPercent: 0.75,
  });
  const model = new AutoTraderExcursionsModel(fixture([open]).source);
  model.start();

  const projected = model.state$.value.trades[0]!;
  assert.equal(
    projected.replayStopLossLabel,
    'None · signal-managed; no hard barrier',
  );
  assert.equal(
    projected.replayTakeProfitLabel,
    'None · signal-managed; no hard barrier',
  );
  assert.equal(projected.replayExitReasonLabel, 'Pending · position open');
  assert.equal(
    projected.replayTimelineLabel,
    'Signal-managed exit · no hard barrier · position open',
  );
  assert.equal(projected.trade.fallbackStopLossPercent, 0.5);
  assert.equal(projected.trade.fallbackTakeProfitPercent, 0.75);
  model.stop();
});

test('does not infer absent barriers or exit reasons for other contracts', () => {
  const closed = row('closed-unknown', {
    status: 'Closed',
    stopLossPercent: undefined,
    takeProfitPercent: undefined,
    exitReason: undefined,
  });
  const model = new AutoTraderExcursionsModel(fixture([closed]).source);
  model.start();

  const projected = model.state$.value.trades[0]!;
  assert.equal(
    projected.replayStopLossLabel,
    'Unavailable from source evidence',
  );
  assert.equal(
    projected.replayTakeProfitLabel,
    'Unavailable from source evidence',
  );
  assert.equal(
    projected.replayExitReasonLabel,
    'Unavailable from source evidence',
  );
  assert.match(projected.replayTimelineLabel, /^Closed /);
  model.stop();
});

test('repeated activation is idempotent and source updates reproject', () => {
  const f = fixture([row('one')]);
  const model = new AutoTraderExcursionsModel(f.source);
  model.start();
  model.start();
  assert.deepEqual(f.counts(), [1, 0]);
  f.state$.next({ loading: true, rows: [row('two')], closedLedgerRows: [] });
  assert.equal(model.state$.value.loading, true);
  assert.deepEqual(
    model.state$.value.trades.map((t) => t.id),
    ['two'],
  );
  model.stop();
  model.stop();
  assert.deepEqual(f.counts(), [1, 1]);
});
