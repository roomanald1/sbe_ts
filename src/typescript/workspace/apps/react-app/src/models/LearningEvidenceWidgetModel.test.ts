import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { BehaviorSubject } from 'rxjs';
import { AutoTraderModel } from './AutoTraderModel';
import {
  AutoTraderLearningWidgetModel,
  projectLearningWidgetState,
  type EvidenceRequestsResponse,
  type AutoTraderLearningWidgetState,
} from './AutoTraderLearningWidgetModel';
import {
  LearningEvidenceWidgetModel,
  projectLearningEvidenceWidget,
} from './LearningEvidenceWidgetModel';

function baseState() {
  const source = new AutoTraderModel().state$.value;
  return projectLearningWidgetState(source, null, undefined, false);
}

function sourceModelFixture(
  state: AutoTraderLearningWidgetState = baseState(),
) {
  const state$ = new BehaviorSubject(state);
  let starts = 0;
  let stops = 0;
  const pendingRefreshes: Array<() => void> = [];
  const model = {
    state$,
    start: () => {
      starts += 1;
    },
    stop: () => {
      stops += 1;
    },
    refreshSummary: () =>
      new Promise<void>((resolve) => pendingRefreshes.push(resolve)),
    refreshDecisions: () =>
      new Promise<void>((resolve) => pendingRefreshes.push(resolve)),
    refreshEvidenceRequests: () =>
      new Promise<void>((resolve) => pendingRefreshes.push(resolve)),
  } as unknown as AutoTraderLearningWidgetModel;
  return {
    model,
    state$,
    pendingRefreshes,
    get starts() {
      return starts;
    },
    get stops() {
      return stops;
    },
  };
}

function stateWithEvidence(): AutoTraderLearningWidgetState {
  const base = baseState();
  const coverage = (symbol: string, strategy: string) => ({
    symbol,
    strategy,
    profile_id: `${symbol}-profile`,
    regime: null,
    horizon: null,
    coverage_scope: 'symbol_strategy_profile_aggregate',
    coverage_status: 'missing',
    gap_reason: 'No samples reported',
    sample_count: 0,
    effective_sample_size: 0,
    last_sample_timestamp_ms: null,
    last_sample_age_ms: null,
    regime_horizon_coverage: 'unavailable',
  });
  const evidence: EvidenceRequestsResponse = {
    as_of_ms: 1_000,
    total_count: 0,
    omitted_count: 0,
    total_coverage_cohorts: 2,
    omitted_coverage_cohorts: 0,
    requests: [],
    coverage_cohorts: [
      coverage('BTC-USDT', 'live-momentum'),
      coverage('ETH-USDT', 'live-order-book'),
    ],
  };
  return { ...base, evidenceRequests: evidence };
}

function request(status: string, symbol: string) {
  return {
    request: {
      symbol,
      strategy: 'live-momentum',
      profile_id: `${symbol}-profile`,
      regime: 'trend',
      horizon: '1h',
      status,
      attempts: 1,
      created_at_ms: 900,
      updated_at_ms: 950,
      next_attempt_at_ms: 1_100,
      reason: null,
    },
    as_of_ms: 1_000,
    coverage_scope: 'symbol_strategy_profile_aggregate',
    coverage_status: 'missing',
    gap_reason: 'No samples reported',
    sample_count: 0,
    effective_sample_size: 0,
    last_sample_timestamp_ms: null,
    last_sample_age_ms: null,
    regime_horizon_coverage: 'unavailable',
  };
}

describe('LearningEvidenceWidgetModel', () => {
  it('uses authoritative request-status totals beyond the bounded detail page', () => {
    const state = stateWithEvidence();
    const evidence = state.evidenceRequests!;
    evidence.total_count = 120;
    evidence.omitted_count = 118;
    evidence.requests = [
      request('pending', 'BTC-USDT'),
      request('completed', 'ETH-USDT'),
    ];
    evidence.status_counts = {
      pending: 101,
      running: 4,
      dispatched: 10,
      completed: 3,
      failed: 2,
    };

    const view = projectLearningEvidenceWidget(state);
    assert.deepEqual(view.requestStates, [
      { status: 'pending', count: 101 },
      { status: 'running', count: 4 },
      { status: 'dispatched', count: 10 },
      { status: 'completed', count: 3 },
      { status: 'failed', count: 2 },
    ]);
    assert.equal(view.requests?.length, 2);
    assert.equal(view.requestTotal, 120);
    assert.equal(view.omittedRequests, 118);
  });

  it('does not infer global request states from an incomplete legacy detail page', () => {
    const state = stateWithEvidence();
    const evidence = state.evidenceRequests!;
    evidence.total_count = 120;
    evidence.omitted_count = 119;
    evidence.requests = [request('pending', 'BTC-USDT')];
    delete evidence.status_counts;

    const view = projectLearningEvidenceWidget(state);
    assert.equal(view.requestStates, null);
    assert.equal(view.requests?.length, 1);
    assert.equal(view.requestTotal, 120);
    assert.equal(view.omittedRequests, 119);
  });

  it('preserves duplicate source cohort rows with unique projected identities', () => {
    const state = stateWithEvidence();
    const cohort = state.evidenceRequests!.coverage_cohorts[0]!;
    state.evidenceRequests!.coverage_cohorts = [cohort, { ...cohort }];
    state.evidenceRequests!.total_coverage_cohorts = 2;
    const view = projectLearningEvidenceWidget(state);
    assert.equal(view.cohorts?.length, 2);
    assert.deepEqual(
      view.cohorts?.map(({ symbol }) => symbol),
      ['BTC-USDT', 'BTC-USDT'],
    );
    assert.notEqual(view.cohorts?.[0]?.id, view.cohorts?.[1]?.id);
    assert.equal(view.cohorts?.[0]?.rawSamples, view.cohorts?.[1]?.rawSamples);
  });

  it('owns tab, filter and refresh state and follows source updates', async () => {
    const fixture = sourceModelFixture();
    const model = new LearningEvidenceWidgetModel(() => fixture.model);
    assert.equal(model.state$.value.dataStatus, 'inactive');

    model.start();
    model.start();
    assert.equal(fixture.starts, 1);
    fixture.state$.next(stateWithEvidence());
    model.setFilters({ symbol: 'BTC-USDT', strategy: 'live-momentum' });
    model.setTab('activity');
    assert.equal(model.state$.value.tab, 'activity');
    assert.deepEqual(
      model.state$.value.visibleCohorts?.map(({ symbol }) => symbol),
      ['BTC-USDT'],
    );
    assert.deepEqual(model.state$.value.visibleGapReasons, [
      { reason: 'No samples reported', cohortRows: 1 },
    ]);
    assert.deepEqual(model.state$.value.filters, {
      symbol: 'BTC-USDT',
      strategy: 'live-momentum',
    });

    const pending = model.refresh();
    assert.equal(model.state$.value.refreshing, true);
    assert.equal(fixture.pendingRefreshes.length, 3);
    fixture.pendingRefreshes.forEach((resolve) => resolve());
    await pending;
    assert.equal(model.state$.value.refreshing, false);
    assert.ok(model.state$.value.lastRefreshAttemptAt != null);
    model.stop();
    assert.equal(fixture.stops, 1);
  });

  it('reports source staleness and errors without replacing missing values with zero', () => {
    const fixture = sourceModelFixture();
    const model = new LearningEvidenceWidgetModel(() => fixture.model);
    model.start();
    const stale = stateWithEvidence();
    stale.evidenceRequests!.coverage_cohorts[0].coverage_status = 'stale';
    stale.evidenceRequestError = 'coverage refresh failed';
    fixture.state$.next(stale);
    assert.equal(model.state$.value.stale, true);
    assert.equal(model.state$.value.dataStatus, 'partial');
    assert.equal(model.state$.value.view.cohorts?.[0]?.rawSamples, 0);
    assert.equal(model.state$.value.view.cohorts?.[0]?.effectiveSamples, 0);
    const recovered = stateWithEvidence();
    fixture.state$.next(recovered);
    assert.equal(model.state$.value.stale, false);
    assert.equal(model.state$.value.view.coverageError, undefined);
    model.stop();
  });

  it('fences old source updates after stop and uses a fresh model on reactivation', async () => {
    const instances: ReturnType<typeof sourceModelFixture>[] = [];
    const create = () => {
      const fixture = sourceModelFixture();
      instances.push(fixture);
      return fixture.model;
    };
    const model = new LearningEvidenceWidgetModel(create);
    model.start();
    const oldInstance = instances[0];
    const pending = model.refresh();
    assert.equal(oldInstance.pendingRefreshes.length, 3);
    model.stop();
    const emissionsAfterStop = model.state$.value.view.cohorts;
    oldInstance.state$.next(stateWithEvidence());
    oldInstance.pendingRefreshes.forEach((resolve) => resolve());
    await pending;
    assert.equal(model.state$.value.view.cohorts, emissionsAfterStop);

    model.start();
    assert.equal(instances.length, 2);
    assert.equal(instances[1].starts, 1);
    assert.equal(model.state$.value.view.cohorts, null);
    model.stop();
  });

  it('keeps filter state isolated between widget instances', () => {
    const firstSource = sourceModelFixture(stateWithEvidence());
    const secondSource = sourceModelFixture(stateWithEvidence());
    const first = new LearningEvidenceWidgetModel(() => firstSource.model);
    const second = new LearningEvidenceWidgetModel(() => secondSource.model);
    first.setFilters({ symbol: 'BTC-USDT' });
    second.setFilters({ symbol: 'ETH-USDT' });
    assert.deepEqual(
      first.state$.value.visibleCohorts?.map(({ symbol }) => symbol),
      ['BTC-USDT'],
    );
    assert.deepEqual(
      second.state$.value.visibleCohorts?.map(({ symbol }) => symbol),
      ['ETH-USDT'],
    );
    first.stop();
    second.stop();
  });

  it('owns transient Learning confirmation state and clears it on disposal', () => {
    const fixture = sourceModelFixture();
    const model = new LearningEvidenceWidgetModel(() => fixture.model);
    model.start();
    model.setPendingControlChange({ learningEnabled: true });
    assert.deepEqual(model.state$.value.pendingControlChange, {
      learningEnabled: true,
    });
    model.setPendingControlChange(null);
    assert.equal(model.state$.value.pendingControlChange, null);
    model.setPendingControlChange({ observationOnly: false });
    model.stop();
    assert.equal(model.state$.value.pendingControlChange, null);
  });
});
