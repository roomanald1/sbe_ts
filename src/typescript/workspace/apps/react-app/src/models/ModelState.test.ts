import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { AutoTraderModel } from './AutoTraderModel';
import { AutoTraderOutcomesModel } from './AutoTraderOutcomesModel';
import { AutoTraderScoutModel } from './AutoTraderScoutModel';
import { PriceChangeChartModel } from './PriceChangeChartModel';
import { TradeTicketModel } from './TradeTicketModel';
import { fetchFeeRates } from './fee_rates';
import type { Connection } from '../connection';

const connection = {} as Connection;

describe('model initial state and simple actions', () => {
  it('updates AutoTraderModel limit inputs in state', () => {
    const model = new AutoTraderModel();
    model.setLimits('250', '2000', '25', '15', '8');
    assert.equal(model.state$.value.maxOrderNotional, '250');
    assert.equal(model.state$.value.dailyNotionalLimit, '2000');
    assert.equal(model.state$.value.explorationPercent, '15');
    model.stop();
  });

  it('initializes outcomes and scout models in loading state', () => {
    const outcomes = new AutoTraderOutcomesModel();
    assert.equal(outcomes.state$.value.loading, true);
    assert.deepEqual(outcomes.state$.value.rows, []);
    const scouts = new AutoTraderScoutModel();
    assert.deepEqual(scouts.state$.value.rows, []);
    assert.equal(scouts.state$.value.loading, true);
    outcomes.stop();
    scouts.stop();
  });

  it('updates chart dimensions and selects symbols', () => {
    const model = new PriceChangeChartModel({
      changes: { ticks: [], histories: new Map() },
      initialSymbol: 'BTC-USDT',
    });
    assert.equal(model.getSnapshot().chartSize.width, 900);
    model.setChartSize(0, 300);
    assert.equal(model.getSnapshot().chartSize.width, 900);
    model.setChartSize(640, 320);
    assert.deepEqual(model.getSnapshot().chartSize, {
      width: 640,
      height: 320,
    });
    model.selectSymbol('ETH-USDT');
    assert.equal(model.props$.value.initialSymbol, 'BTC-USDT');
  });

  it('initializes trade ticket and updates order fields', () => {
    const model = new TradeTicketModel({
      symbol: 'BTC-USDT',
      initialSide: 'sell',
      connection,
    });
    assert.equal(model.state$.value.side, 'sell');
    assert.equal(model.state$.value.barrierDirection, 'above');
    model.setQuantity('2.5');
    model.setOrderType('limit');
    assert.equal(model.state$.value.quantity, '2.5');
    assert.equal(model.state$.value.orderType, 'limit');
    model.stop();
  });
});

describe('fee rate lookup', () => {
  it('returns no fee rates before a position snapshot is available', async () => {
    assert.equal(await fetchFeeRates(), undefined);
  });
});
