import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildActivityOnlyActiveOrders,
  exactActivityStrategyForOrderId,
  parseAutoTraderAuditOrderIdentities,
  parsePaperExchangeFillEvidence,
} from './OrdersPositionsWidgetModel';

describe('paper execution evidence', () => {
  it('links fill strategy by an exact execution or client order identity only', () => {
    const orders = [
      {
        execution_order_id: 'exchange-1',
        client_order_id: 'autotrader:v1:opportunity:1',
        strategy: 'live-momentum',
      },
    ];
    assert.equal(
      exactActivityStrategyForOrderId(orders, 'autotrader:v1:opportunity:1'),
      'live-momentum',
    );
    assert.equal(
      exactActivityStrategyForOrderId(orders, 'exchange-1'),
      'live-momentum',
    );
    assert.equal(exactActivityStrategyForOrderId(orders, 'unknown'), null);
    assert.equal(
      exactActivityStrategyForOrderId(
        [
          ...orders,
          { client_order_id: 'autotrader:v1:opportunity:1', strategy: 'other' },
        ],
        'autotrader:v1:opportunity:1',
      ),
      null,
    );
    assert.equal(
      exactActivityStrategyForOrderId(
        [
          ...orders,
          {
            client_order_id: 'autotrader:v1:opportunity:1',
            exchange_order_id: 'exchange-1',
            strategy: 'live-momentum',
            status: 'filled',
          },
        ],
        'exchange-1',
      ),
      'live-momentum',
    );
  });

  it('retains AutoTrader resting orders when PM has not reconciled their identity', () => {
    const rows = buildActivityOnlyActiveOrders(
      [
        {
          timestamp: 100,
          symbol: 'BTC-USDT',
          side: 'buy',
          execution_order_id: 'paper-order-1',
          client_order_id: 'client-1',
          strategy: 'live-momentum',
          status: 'resting',
          quantity: 0.01,
        },
        {
          timestamp: 101,
          symbol: 'ETH-USDT',
          side: 'buy',
          execution_order_id: 'paper-order-2',
          strategy: 'live-trade-flow',
          status: 'resting',
        },
        {
          timestamp: 102,
          symbol: 'DOGE-USDT',
          side: 'sell',
          execution_order_id: 'paper-order-4',
          strategy: 'live-order-book',
          status: 'resting',
        },
        {
          timestamp: 103,
          symbol: 'SOL-USDT',
          side: 'buy',
          execution_order_id: 'paper-order-3',
          status: 'cancelled',
        },
      ],
      [{ id: 'paper-order-2', symbol: 'ETH-USDT', side: 'buy', quantity: 1 }],
    );

    assert.equal(rows.length, 2);
    assert.equal(rows[0].id, 'paper-order-4');
    assert.equal(rows[1].id, 'paper-order-1');
    assert.equal(rows[1].status, 'resting');
    assert.equal(rows[1].lifecycle?.source, 'auto_trader_activity');
  });

  it('preserves order-side, type, quantity and price fields from audit payloads', () => {
    const rows = parseAutoTraderAuditOrderIdentities({
      items: [
        {
          timestamp: 1_700,
          symbol: 'ADA-USDT',
          side: 'buy',
          exchange_order_id: 'order-1',
          client_order_id: 'client-1',
          order_type: 'PostOnlyLimit',
          submitted_limit_price: 0.42,
          quantity: 12.5,
          filled_quantity: 2.5,
          average_price: 0.419,
          status: 'resting',
        },
        {
          timestamp: 1_701,
          stage: 'exit:stop:1701',
          symbol: 'ADA-USDT',
          status: 'filled',
        },
      ],
    });

    assert.equal(rows?.length, 1);
    assert.equal(rows?.[0].side, 'buy');
    assert.equal(rows?.[0].order_type, 'PostOnlyLimit');
    assert.equal(rows?.[0].submitted_limit_price, 0.42);
    assert.equal(rows?.[0].quantity, 12.5);
    assert.equal(rows?.[0].filled_quantity, 2.5);
    assert.equal(rows?.[0].average_price, 0.419);
  });

  it('coalesces exchange and execution IDs through terminal transitions without merging distinct children', () => {
    const activeSubmission = {
      timestamp: 100,
      symbol: 'ADA-USDT',
      exchange_order_id: 'order-1',
      client_order_id: 'client-1',
      parent_order_id: 'parent-1',
      status: 'resting',
    } as const;
    const terminalTransition = {
      timestamp: 101,
      symbol: 'ADA-USDT',
      execution_order_id: 'order-1',
      parent_order_id: 'parent-1',
      side: 'buy',
      order_type: 'PostOnlyLimit',
      submitted_limit_price: 0.42,
      quantity: 12.5,
      filled_quantity: 0,
      status: 'expired_or_cancelled',
    } as const;
    assert.deepEqual(
      buildActivityOnlyActiveOrders([activeSubmission, terminalTransition], []),
      [],
    );

    const distinctChildren = buildActivityOnlyActiveOrders(
      [
        {
          ...activeSubmission,
          exchange_order_id: 'order-2',
          client_order_id: 'client-2',
        },
        {
          ...activeSubmission,
          exchange_order_id: 'order-3',
          client_order_id: 'client-3',
        },
      ],
      [],
    );
    assert.deepEqual(distinctChildren.map((order) => order.id).sort(), [
      'order-2',
      'order-3',
    ]);
  });

  it('does not count repeated protection fills as pending orders', () => {
    const protectionEvents = [
      {
        timestamp: 200,
        stage: 'exit:stop:200',
        exchange_order_id: 'stop-1',
        status: 'filled',
      },
      {
        timestamp: 201,
        stage: 'exit:stop:201',
        exchange_order_id: 'stop-2',
        status: 'filled',
      },
    ];
    assert.deepEqual(buildActivityOnlyActiveOrders(protectionEvents, []), []);
  });

  it('does not count an accepted opportunity as a resting exchange order', () => {
    assert.deepEqual(
      buildActivityOnlyActiveOrders(
        [
          {
            timestamp: 100,
            symbol: 'BTC-USDT',
            exchange_order_id: 'autotrader:v1:opportunity:reset-example:490',
            status: 'accepted',
          },
          {
            timestamp: 101,
            symbol: 'ADA-USDT',
            exchange_order_id: 'order-1',
            status: 'accepted',
          },
        ],
        [],
      ).map((order) => order.id),
      ['order-1'],
    );
  });

  it('parses complete and partial Paper Exchange fill evidence without fabricating totals', () => {
    const base = {
      sourceEpoch: 'paper-epoch',
      retrievedAtMs: 500,
      windowStartMs: 100,
      items: [
        {
          sourceCursor: 8,
          executionId: 'fill-8',
          orderId: 'order-8',
          symbol: 'BTC-USDT',
          side: 'buy',
          quantity: 0.2,
          price: 42_000,
          timestampMs: 490,
          quoteEvidence: { book_updated_at_ms: 489 },
          executionOrigin: 'paper_execution',
        },
      ],
      hasMore: false,
      nextCursor: null,
      scanTruncated: false,
      scannedRows: 1,
      scanLimit: 10_000,
      pageLimit: 100,
    };
    const complete = parsePaperExchangeFillEvidence({
      ...base,
      sourceStatus: 'available',
      totalStatus: 'complete',
      totalMatching: 1,
    });
    assert.equal(complete?.totalMatching, 1);
    assert.equal(complete?.items[0].executionId, 'fill-8');

    const partial = parsePaperExchangeFillEvidence({
      ...base,
      sourceStatus: 'partial',
      totalStatus: 'partial',
      totalMatching: null,
      scanTruncated: true,
      hasMore: true,
      nextCursor: 8,
    });
    assert.equal(partial?.totalMatching, null);
    assert.equal(partial?.totalStatus, 'partial');
    assert.equal(
      parsePaperExchangeFillEvidence({
        ...base,
        sourceStatus: 'available',
        totalStatus: 'complete',
        totalMatching: 0,
        items: [{}],
      })?.items.length,
      0,
    );
  });
});
