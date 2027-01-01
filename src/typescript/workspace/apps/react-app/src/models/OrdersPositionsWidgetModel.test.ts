import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type { AutoTraderOutcome } from './AutoTraderOutcomesModel';
import { AutoTraderScoutModel } from './AutoTraderScoutModel';
import type { AutoTraderScoutPosition } from './AutoTraderScoutModel';
import {
  barriersForPosition,
  buildActivityOnlyTerminalOrders,
  groupClosedPositionRows,
  linkActivityOrder,
  OrdersPositionsWidgetModel,
  parseLifecycleHistory,
  projectScoutOutcomes,
  projectPositionStructureOverlay,
  sortClosedPositions,
  sortOpenPositions,
  terminalPathForOrder,
  type LifecycleOrder,
} from './OrdersPositionsWidgetModel';
import { BehaviorSubject } from 'rxjs';

function scoutOutcome(
  overrides: Partial<AutoTraderScoutPosition> = {},
): AutoTraderScoutPosition {
  return {
    decisionId: 'scout-decision',
    symbol: 'BTC-USDT',
    strategy: 'scout-trend',
    source: 'Scout',
    exitScenario: 'strategy',
    direction: 'bullish',
    strength: 1,
    openedAt: 1_000,
    status: 'Open',
    takerFeeRate: 0,
    ...overrides,
  };
}

function outcome(
  overrides: Partial<AutoTraderOutcome> = {},
): AutoTraderOutcome {
  return {
    rowId: 'open:BTC-USDT:trend',
    status: 'Open',
    decisionId: 'decision-1',
    symbol: 'BTC-USDT',
    side: 'buy',
    openedAt: 1_000,
    quantity: 1,
    signedQuantity: 1,
    entryPrice: 100,
    pnl: 0,
    entryFees: 0,
    estimatedExitFeeRate: 0,
    estimatedExitSlippageBps: 0,
    pnlQuoteCurrency: 'USDT',
    strategy: 'trend-50-200',
    direction: 'bullish',
    strength: null,
    scout: false,
    source: 'unknown',
    components: {},
    ...overrides,
  };
}

describe('OrdersPositionsWidgetModel', () => {
  it('projects decision-time structure geometry only for matching trade symbols', () => {
    const structure = outcome({
      decisionAt: 1_500,
      structureAttribution: {
        schemaVersion: 'structure_attribution:v1',
        catalogueId: 'REV-SFP',
        detectorId: 'REV-SFP:v1',
        detectorVersion: 'REV-SFP:v1',
        variantId: 'sweep-reclaim',
        parametersSha256: `sha256:${'a'.repeat(64)}`,
        opportunityClusterId: 'cluster-9',
        armRole: 'baseline',
        context: {
          timeframe: '5m',
          direction: 'bullish',
          level: 100,
          sweep_extreme: 95,
          target_level: 110,
          occurred_at_ms: 900,
          detected_at_ms: 950,
          confirmed_at_ms: 1_000,
          expiry_at_ms: 2_000,
        },
      },
      structurePolicyReference: {
        policyId: 'policy-1',
        policyVersion: 3,
        policyHash: `sha256:${'b'.repeat(64)}`,
        profileId: 'profile-1',
        profileVersion: 2,
      },
    });
    const projected = projectPositionStructureOverlay(structure, 'BTCUSDT');
    assert.equal(projected?.status, 'known');
    assert.equal(projected?.lifecycle, 'confirmed');
    assert.equal(projected?.hindsight, 'not_provided');
    assert.equal(projected?.basis, 'decision_time');
    assert.equal(projected?.policyReferenceStatus, 'known');
    assert.equal(projected?.occurrenceTimeMs, 900);
    assert.equal(projected?.detectedAtMs, 950);
    assert.equal(projected?.confirmedAtMs, 1_000);
    assert.equal(projected?.expiryAtMs, 2_000);
    assert.deepEqual(projected?.points, [
      { timestamp: 900, price: 100, role: 'level' },
      { timestamp: 900, price: 95, role: 'sweep extreme' },
      { timestamp: 900, price: 110, role: 'target' },
    ]);
    assert.equal(projected?.policyReference?.policyId, 'policy-1');
    assert.equal(
      projectPositionStructureOverlay(structure, 'ETHUSDT'),
      undefined,
    );

    const legacy = projectPositionStructureOverlay(outcome(), 'BTC-USDT');
    assert.equal(legacy?.status, 'unknown');
    assert.equal(legacy?.lifecycle, 'unknown');
    assert.equal(legacy?.hindsight, 'not_provided');
    assert.equal(legacy?.policyReferenceStatus, 'unknown');
    assert.deepEqual(legacy?.points, []);
  });

  it('projects source-measured harmonic ratios and candidate zone only after confirmation by decision', () => {
    const sourced = outcome({
      decisionAt: 1_000,
      structureAttribution: {
        schemaVersion: 'structure_attribution:v1',
        catalogueId: 'HARM-ABCD',
        detectorId: 'HARM-ABCD:v1',
        detectorVersion: 'HARM-ABCD:v1',
        variantId: 'equal-leg',
        parametersSha256: `sha256:${'a'.repeat(64)}`,
        opportunityClusterId: 'harm-op-1',
        armRole: 'primary',
        context: {
          confirmed_at_ms: 950,
          structure_pattern_geometry: {
            detector_id: 'HARM-ABCD:v1',
            confirmed_at_ms: 950,
            harmonic_geometry: {
              measured_ratios: { cd_ab: 1.02, bc_ab: 0.618 },
              ratio_residuals: { cd_ab_to_equal_leg: 0.02 },
              completion_zone_lower: 84.5,
              completion_zone_upper: 86.25,
              completion_zone_atr: 0.35,
            },
          },
        },
      },
    });
    const projected = projectPositionStructureOverlay(sourced);
    assert.deepEqual(projected?.harmonicEvidence, {
      measuredRatios: [
        { name: 'bc_ab', value: 0.618 },
        { name: 'cd_ab', value: 1.02 },
      ],
      ratioResiduals: [{ name: 'cd_ab_to_equal_leg', value: 0.02 }],
      completionZone: { lower: 84.5, upper: 86.25, atr: 0.35 },
    });

    const laterConfirmation = projectPositionStructureOverlay({
      ...sourced,
      structureAttribution: {
        ...sourced.structureAttribution!,
        context: {
          ...sourced.structureAttribution!.context!,
          confirmed_at_ms: 1_100,
          structure_pattern_geometry: {
            ...sourced.structureAttribution!.context!
              .structure_pattern_geometry!,
            confirmed_at_ms: 1_100,
          },
        },
      },
    });
    assert.equal(laterConfirmation?.harmonicEvidence, undefined);

    const unsupportedDetector = projectPositionStructureOverlay({
      ...sourced,
      structureAttribution: {
        ...sourced.structureAttribution!,
        detectorId: 'CLASS-DOUBLE:v1',
      },
    });
    assert.equal(unsupportedDetector?.harmonicEvidence, undefined);
  });

  it('keeps post-decision invalidation separate from the decision-time lifecycle', () => {
    const projected = projectPositionStructureOverlay(
      outcome({
        decisionAt: 1_000,
        structureAttribution: {
          schemaVersion: 'structure_attribution:v1',
          catalogueId: 'REV-SFP',
          detectorId: 'REV-SFP:v1',
          detectorVersion: 'REV-SFP:v1',
          variantId: 'sweep-reclaim',
          parametersSha256: `sha256:${'a'.repeat(64)}`,
          opportunityClusterId: 'op1-0123456789abcdef0123456789abcdef',
          armRole: 'primary',
          context: {
            occurred_at_ms: 800,
            detected_at_ms: 900,
            confirmed_at_ms: 950,
            invalidated_at_ms: 1_500,
            direction: 'bullish',
            timeframe: '1m',
            level: 100,
            sweep_extreme: 99,
          },
        },
      }),
    );

    assert.equal(projected?.status, 'known');
    assert.equal(projected?.lifecycle, 'confirmed');
    assert.deepEqual(projected?.subsequentLifecycle, {
      state: 'invalidated',
      atMs: 1_500,
    });
    assert.ok(
      projected?.points.some((point) => point.role === 'sweep extreme'),
    );
  });

  it('groups summary and fill rows only by a unique canonical trade ID', () => {
    const summary = outcome({
      rowId: 'ledger-summary:trade-1',
      status: 'Closed',
      tradeId: 'trade-1',
      exitReason: 'stop-loss',
      netPnlUsd: -0.01,
    });
    const entryFill = outcome({
      rowId: 'ledger-trade:entry-fill',
      status: 'Closed',
      ledgerTrade: {
        id: 'entry-fill',
        lifecycle: { trade_id: 'trade-1' },
      } as unknown as AutoTraderOutcome['ledgerTrade'],
    });
    const exitFill = outcome({
      rowId: 'ledger-trade:exit-fill',
      status: 'Closed',
      ledgerTrade: {
        id: 'exit-fill',
        lifecycle: { trade_id: 'trade-1' },
      } as unknown as AutoTraderOutcome['ledgerTrade'],
    });
    const sameSymbolOtherTrade = outcome({
      rowId: 'ledger-trade:other-trade',
      status: 'Closed',
      symbol: 'BTC-USDT',
      ledgerTrade: {
        id: 'other-trade',
        lifecycle: { trade_id: 'trade-2' },
      } as unknown as AutoTraderOutcome['ledgerTrade'],
    });
    const legacy = outcome({
      rowId: 'ledger-trade:legacy-fill',
      status: 'Closed',
    });

    const grouped = groupClosedPositionRows([
      summary,
      entryFill,
      exitFill,
      sameSymbolOtherTrade,
      legacy,
    ]);
    assert.equal(grouped.length, 3);
    assert.deepEqual(
      grouped[0].fillDetails.map((fill) => fill.ledgerTrade?.id),
      ['entry-fill', 'exit-fill'],
    );
    assert.equal(grouped[0].exitReason, 'stop-loss');
    assert.equal(grouped[1].rowId, 'ledger-trade:other-trade');
    assert.equal(grouped[1].fillDetails.length, 0);
    assert.equal(grouped[2].rowId, 'ledger-trade:legacy-fill');
  });

  it('projects exit VWAP only from exact-trade linked fills on the closing side', () => {
    const summary = outcome({
      rowId: 'ledger-summary:trade-vwap',
      status: 'Closed',
      tradeId: 'trade-vwap',
      side: 'buy',
    });
    const fill = (
      id: string,
      side: 'buy' | 'sell',
      quantity: number,
      execution_price: number,
    ) =>
      outcome({
        rowId: `ledger-trade:${id}`,
        status: 'Closed',
        tradeId: 'trade-vwap',
        ledgerTrade: {
          id,
          symbol: 'BTC-USDT',
          side,
          quantity,
          execution_price,
          timestamp: 1_000,
          lifecycle: { trade_id: 'trade-vwap' },
        },
      });
    const [closed] = groupClosedPositionRows([
      summary,
      fill('entry', 'buy', 2, 100),
      fill('exit-1', 'sell', 1, 101),
      fill('exit-2', 'sell', 1, 103),
    ]);
    assert.equal(closed.exitExecutionPrice, 102);

    const [entryOnly] = groupClosedPositionRows([
      summary,
      fill('entry-only', 'buy', 2, 100),
    ]);
    assert.equal(entryOnly.exitExecutionPrice, undefined);
  });

  it('keeps unattributed realized parent rows in the full newest-first Closed population', () => {
    const targetRows = [
      {
        parent: '1798724821194',
        symbol: 'BTC-USDT',
        pnl: 0.03610649979117797,
        closedAt: 1_798_724_821_211,
      },
      {
        parent: '1798723966214',
        symbol: 'ETH-USDT',
        pnl: 0.004855808064569533,
        closedAt: 1_798_723_966_226,
      },
      {
        parent: '1798723964894',
        symbol: 'AVAX-USDT',
        pnl: 0.1197133704964859,
        closedAt: 1_798_723_964_911,
      },
    ];
    const newerRows = Array.from({ length: 29 }, (_, index) =>
      outcome({
        rowId: `ledger-summary:newer-${index}`,
        status: 'Closed',
        closedAt: targetRows[0].closedAt + 1 + index,
        strategy: 'live-momentum',
      }),
    );
    const orphanedParentRows = targetRows.map((target) =>
      outcome({
        rowId: `ledger-summary:unattributed-auto-parent:${target.parent}`,
        decisionId: `unattributed-auto-parent:${target.parent}`,
        strategyInstanceId: `unattributed-auto-parent:${target.parent}`,
        status: 'Closed',
        symbol: target.symbol,
        strategy: 'unattributed-auto',
        direction: 'UNATTRIBUTED',
        side: 'unattributed',
        pnl: target.pnl,
        pnlQuoteCurrency: 'USDT',
        openedAt: target.closedAt,
        closedAt: target.closedAt,
        provenance: {
          parentOrderId: target.parent,
          attributionStatus: 'order_history_unavailable',
        },
      }),
    );

    const closed = groupClosedPositionRows([
      ...newerRows,
      ...orphanedParentRows,
    ]);
    const sorted = sortClosedPositions(closed, {
      key: 'closedAt',
      direction: 'desc',
    });

    assert.equal(sorted.length, 32);
    for (const [index, target] of targetRows.entries()) {
      const rank = sorted.findIndex(
        (row) => row.provenance?.parentOrderId === target.parent,
      );
      assert.equal(rank, 29 + index);
      assert.equal(sorted[rank].strategy, 'unattributed-auto');
      assert.equal(sorted[rank].pnl, target.pnl);
    }
  });

  it('parses PM history without defaulting missing contracts or numeric fields', () => {
    assert.equal(parseLifecycleHistory({ orders: [] }), null);
    const parsed = parseLifecycleHistory({
      orders: [{ id: 'order-1', quantity: 1, remaining_quantity: 0 }],
      barrier_orders: [],
      active_orders: [],
      active_barrier_orders: [],
      has_more_orders: false,
      has_more_barrier_orders: false,
      execution_paths: [],
      execution_paths_truncated: true,
    });
    assert.ok(parsed);
    assert.equal(parsed.orders[0].remaining_quantity, 0);
    assert.equal(parsed.hasMoreOrders, false);
    assert.equal(parsed.executionPathsTruncated, true);
    assert.equal(parsed.nextOrdersCursor, null);
  });

  it('links PM order activity by exact stable IDs and never by symbol or time', () => {
    const activity = [
      {
        execution_order_id: 'pm-order-1',
        decision_id: 'decision-1',
        symbol: 'ETH-USDT',
      },
      {
        execution_order_id: 'different-order',
        decision_id: 'decision-2',
        symbol: 'BTC-USDT',
      },
    ];
    const pmOrder: LifecycleOrder = {
      id: 'pm-order-1',
      symbol: 'BTC-USDT',
      timestamp: 1_000,
    };
    assert.equal(
      linkActivityOrder(pmOrder, activity)?.decision_id,
      'decision-1',
    );
    assert.equal(
      linkActivityOrder({ symbol: 'BTC-USDT', timestamp: 1_000 }, activity),
      null,
    );
  });

  it('preserves cancelled or expired terminal reason only for a unique stable order link', () => {
    const order: LifecycleOrder = { id: 'pm-order-1' };
    const paths = [
      {
        order: { id: 'pm-order-1' },
        terminal_reason: 'expired_without_fill',
        terminal_at_ms: 5_000,
      },
      {
        order: { id: 'pm-order-2' },
        terminal_reason: 'cancelled',
        terminal_at_ms: 5_001,
      },
    ];
    assert.equal(
      terminalPathForOrder(order, paths)?.terminal_reason,
      'expired_without_fill',
    );
    assert.equal(terminalPathForOrder({ symbol: 'BTC-USDT' }, paths), null);
    assert.equal(terminalPathForOrder(order, [...paths, paths[0]]), null);
  });

  it('links protective barriers through stable lifecycle or parent-order decision lineage only', () => {
    const position = outcome();
    const activityOrders = [
      { execution_order_id: 'entry-order', decision_id: 'decision-1' },
    ];
    const linked = {
      id: 'barrier-1',
      symbol: 'ETH-USDT',
      parent_order_id: 'entry-order',
      status: 'armed',
    };
    const unrelated = {
      id: 'barrier-2',
      symbol: 'BTC-USDT',
      parent_order_id: 'different-order',
      status: 'armed',
    };
    assert.deepEqual(
      barriersForPosition(position, [linked, unrelated], activityOrders),
      [linked],
    );
    assert.deepEqual(
      barriersForPosition(
        outcome({ decisionId: 'ledger:BTC-USDT:unknown' }),
        [linked],
        activityOrders,
      ),
      [],
    );
    assert.deepEqual(
      barriersForPosition(
        outcome({ tradeId: 'trade-1' }),
        [{ id: 'barrier-3', lifecycle: { trade_id: 'trade-1' } }],
        [],
      ),
      [{ id: 'barrier-3', lifecycle: { trade_id: 'trade-1' } }],
    );
  });

  it('loads the existing bounded PM history contract and records fetch time without synthesizing rows', async () => {
    const requested: string[] = [];
    const model = new OrdersPositionsWidgetModel(
      undefined,
      async (path) => {
        requested.push(path);
        return new Response(
          JSON.stringify({
            orders: [],
            barrier_orders: [],
            active_orders: [],
            active_barrier_orders: [],
            execution_paths: [],
            execution_paths_truncated: false,
            has_more_orders: false,
            has_more_barrier_orders: false,
          }),
          { status: 200 },
        );
      },
      () => 42,
    );
    await model.refreshHistory();
    assert.deepEqual(requested, ['/positions/orders/history?limit=200']);
    assert.equal(model.state$.value.pmAvailable, true);
    assert.equal(model.state$.value.history.activeOrders.length, 0);
    assert.equal(model.state$.value.positions.length, 0);
    assert.equal(model.state$.value.fetchedAtMs, 42);
  });

  it('shows bounded AutoTrader terminal submissions when no exact PM order record is linked', () => {
    const source = Array.from({ length: 3 }, (_, index) => ({
      timestamp: 1_000 + index,
      symbol: 'BTC-USDT',
      side: 'buy',
      execution_order_id: `execution-${index}`,
      decision_id: `decision-${index}`,
      status: index === 2 ? 'resting' : 'expired',
      quantity: 1,
      filled_quantity: 0,
    }));
    const result = buildActivityOnlyTerminalOrders(source, [], 1);
    assert.equal(result.sourceCount, 2);
    assert.equal(result.rows.length, 1);
    assert.equal(result.rows[0].activity.execution_order_id, 'execution-1');
    assert.equal(result.rows[0].activity.filled_quantity, 0);
    assert.equal(result.truncated, true);
  });

  it('deduplicates exact execution/client IDs but does not deduplicate by symbol or time', () => {
    const source = [
      {
        timestamp: 1_000,
        symbol: 'BTC-USDT',
        side: 'buy',
        execution_order_id: 'pm-1',
        status: 'expired',
      },
      {
        timestamp: 1_000,
        symbol: 'BTC-USDT',
        side: 'buy',
        execution_order_id: 'activity-only',
        status: 'cancelled',
      },
      {
        timestamp: 1_000,
        symbol: 'BTC-USDT',
        side: 'buy',
        client_order_id: 'client-match',
        status: 'rejected',
      },
    ];
    const pmOrders: LifecycleOrder[] = [
      { id: 'pm-1', symbol: 'ETH-USDT', timestamp: 7_000 },
      { id: 'pm-3', client_order_id: 'client-match', symbol: 'SOL-USDT' },
    ];
    const result = buildActivityOnlyTerminalOrders(source, pmOrders);
    assert.deepEqual(
      result.rows.map(
        (row) =>
          row.activity.execution_order_id ?? row.activity.client_order_id,
      ),
      ['activity-only'],
    );
  });

  it('does not hide activity records behind an ambiguous shared parent ID', () => {
    const result = buildActivityOnlyTerminalOrders(
      [
        {
          parent_order_id: 'parent',
          status: 'cancelled',
          decision_id: 'decision-1',
        },
      ],
      [
        { id: 'order-a', parent_order_id: 'parent' },
        { id: 'order-b', parent_order_id: 'parent' },
      ],
    );
    assert.equal(result.rows.length, 1);
  });

  it('sorts open and closed rows stably by selected table keys while keeping missing values last', () => {
    const open = [
      outcome({
        rowId: 'b',
        symbol: 'ETH-USDT',
        openedAt: 2_000,
        entryNotionalUsd: 20,
      }),
      outcome({
        rowId: 'a',
        symbol: 'BTC-USDT',
        openedAt: 1_000,
        entryNotionalUsd: 10,
      }),
      outcome({ rowId: 'c', symbol: 'SOL-USDT', openedAt: 3_000 }),
    ];
    assert.deepEqual(
      sortOpenPositions(open, { key: 'symbol', direction: 'asc' }).map(
        (row) => row.rowId,
      ),
      ['a', 'b', 'c'],
    );
    assert.deepEqual(
      sortOpenPositions(open, { key: 'notional', direction: 'desc' }).map(
        (row) => row.rowId,
      ),
      ['b', 'a', 'c'],
    );
    const closed = [
      {
        ...open[0],
        status: 'Closed' as const,
        closedAt: 4_000,
        totalFees: 2,
        fillDetails: [],
      },
      {
        ...open[1],
        status: 'Closed' as const,
        closedAt: 3_000,
        totalFees: 1,
        fillDetails: [],
      },
    ];
    assert.deepEqual(
      sortClosedPositions(closed, { key: 'closedAt', direction: 'desc' }).map(
        (row) => row.rowId,
      ),
      ['b', 'a'],
    );
  });

  it('keeps sort commands in the per-widget model state', () => {
    const model = new OrdersPositionsWidgetModel();
    model.sortOpenBy('strategy');
    assert.deepEqual(model.state$.value.openSort, {
      key: 'strategy',
      direction: 'asc',
    });
    model.sortOpenBy('strategy');
    assert.deepEqual(model.state$.value.openSort, {
      key: 'strategy',
      direction: 'desc',
    });
    model.sortClosedBy('net');
    assert.deepEqual(model.state$.value.closedSort, {
      key: 'net',
      direction: 'asc',
    });
    model.stop();
  });

  it('keeps population selection independent per widget model', () => {
    const first = new OrdersPositionsWidgetModel();
    const second = new OrdersPositionsWidgetModel();
    first.setPopulation('scouts');
    assert.equal(first.state$.value.population, 'scouts');
    assert.equal(second.state$.value.population, 'autotrader');
    first.stop();
    second.stop();
  });

  it('requests the selected Scout status from the server and resets pagination', () => {
    const filters: Array<{ status?: string; page?: number }> = [];
    const scouts = {
      setFilters(value: { status?: string; page?: number }) {
        filters.push(value);
      },
      stop() {},
    } as unknown as AutoTraderScoutModel;
    const model = new OrdersPositionsWidgetModel(
      undefined,
      undefined,
      undefined,
      scouts,
    );

    model.setScoutStatus('closed');
    model.setScoutPage(2);

    assert.deepEqual(filters, [{ status: 'closed', page: 0 }, { page: 2 }]);
    model.stop();
  });

  it('projects an outcome transition into exactly one open or resolved population', () => {
    const open = scoutOutcome();
    const openProjection = projectScoutOutcomes([open]);
    assert.deepEqual(
      openProjection.openRows.map((row) => row.decisionId),
      [open.decisionId],
    );
    assert.equal(openProjection.resolvedRows.length, 0);
    const resolved = scoutOutcome({
      status: 'Won',
      closedAt: 2_000,
      netReturnPercent: 0.75,
    });
    const resolvedProjection = projectScoutOutcomes([resolved]);
    assert.equal(resolvedProjection.openRows.length, 0);
    assert.deepEqual(
      resolvedProjection.resolvedRows.map((row) => row.decisionId),
      [open.decisionId],
    );
    assert.equal(resolvedProjection.resolvedMeanNetReturnPercent, 0.75);
  });

  it('unsubscribes from Scout updates on stop', async () => {
    const baseScoutState = new AutoTraderScoutModel().state$.value;
    const scoutState$ = new BehaviorSubject(baseScoutState);
    let scoutsStopped = 0;
    let outcomesStopped = 0;
    const scouts = {
      state$: scoutState$,
      setFilters() {},
      start() {},
      stop() {
        scoutsStopped += 1;
      },
    } as unknown as AutoTraderScoutModel;
    const outcomes = {
      state$: new BehaviorSubject({
        rows: [],
        closedLedgerRows: [],
        strategyOrders: [],
        loading: false,
      }),
      start() {},
      stop() {
        outcomesStopped += 1;
      },
    } as unknown as import('./AutoTraderOutcomesModel').AutoTraderOutcomesModel;
    const model = new OrdersPositionsWidgetModel(
      outcomes,
      async () =>
        new Response(
          JSON.stringify({
            orders: [],
            barrier_orders: [],
            active_orders: [],
            active_barrier_orders: [],
          }),
          { status: 200 },
        ),
      Date.now,
      scouts,
    );
    model.start();
    const workerTimings = [
      { strategy: 'live-momentum', elapsedMs: 27 },
      { strategy: 'live-order-book', elapsedMs: 91 },
    ];
    scoutState$.next({
      ...baseScoutState,
      rows: [scoutOutcome()],
      workerTimings,
      loading: false,
    });
    assert.equal(model.state$.value.scoutRows.length, 1);
    assert.deepEqual(model.state$.value.scoutWorkerTimings, workerTimings);
    model.stop();
    scoutState$.next({
      ...baseScoutState,
      rows: [scoutOutcome({ decisionId: 'after-stop' })],
      loading: false,
    });
    assert.equal(model.state$.value.scoutRows[0].decisionId, 'scout-decision');
    assert.equal(scoutsStopped, 1);
    assert.equal(outcomesStopped, 1);
  });
});
