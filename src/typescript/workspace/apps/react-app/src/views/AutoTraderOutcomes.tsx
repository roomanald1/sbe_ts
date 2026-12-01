import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { AgGridReact } from 'ag-grid-react';
import {
  ClientSideRowModelModule,
  ModuleRegistry,
  themeQuartz,
  type ColDef,
  type GridApi,
  type IRowNode,
} from 'ag-grid-community';
import {
  AutoTraderOutcomesModel,
  type AutoTraderOutcome,
} from '../models/AutoTraderOutcomesModel';
import type { SymbolPriceTick } from '../types/symbol_price';
import { formatForSymbol } from '../instrument_precision';
import { useBehaviorSnapshot } from '@workspace/ui-platform';
import { FeedToolbar } from './FeedToolbar';
import { money, strategyLabel } from './AutoTraderOrderGrid';

ModuleRegistry.registerModules([ClientSideRowModelModule]);
const theme = themeQuartz.withParams({
  accentColor: '#8296ad',
  backgroundColor: '#0d0f12',
  borderColor: '#242a31',
  foregroundColor: '#e7e7e7',
  headerBackgroundColor: '#11151a',
  headerTextColor: '#a0a6ad',
  rowHoverColor: '#141b24',
});
const pct = (v: unknown) =>
  typeof v === 'number' && Number.isFinite(v) ? v.toFixed(3) + '%' : '—';
const preciseUsd = new Intl.NumberFormat(undefined, {
  minimumFractionDigits: 5,
  maximumFractionDigits: 5,
  signDisplay: 'always',
});
const entryOrderTypeLabel = (value: string) => {
  const type = value.split(' · ')[0];
  if (['dated-carry', 'ScheduledExecution', 'Twap', 'Vwap'].includes(type))
    return '';
  return (
    {
      Ioc: 'IOC',
      PostOnlyLimit: 'Post-only limit',
      Fok: 'FOK',
      Gtd: 'GTD',
      Market: 'Market',
      Limit: 'Limit',
    }[type] ?? type.replace(/([a-z])([A-Z])/g, '$1 $2')
  );
};
const usd = new Intl.NumberFormat(undefined, {
  style: 'currency',
  currency: 'USD',
  minimumFractionDigits: 3,
  maximumFractionDigits: 3,
});
const signed = {
  'pnl-positive': (p: { value: unknown }) =>
    typeof p.value === 'number' && p.value > 0,
  'pnl-negative': (p: { value: unknown }) =>
    typeof p.value === 'number' && p.value < 0,
};
type OutcomeGridRow = AutoTraderOutcome & { markPrice?: number };
const OUTCOMES_COLUMN_STATE_KEY = 'auto-trader-outcomes-column-state';
const CLOSED_OUTCOMES_COLUMN_WIDTHS: Record<string, number> = {
  Symbol: 72,
  'Live gates': 64,
  Strategy: 118,
  Source: 80,
  'Entry mode': 80,
  'Strategy instance ID': 115,
  'Trade type': 82,
  Side: 48,
  Quantity: 72,
  Entry: 84,
  Closed: 112,
  'Pre-fee P&L (USD)': 112,
  'Fees (USD)': 90,
  'Net USD': 88,
};
const LIVE_OUTCOMES_COLUMN_WIDTHS: Record<string, number> = {
  Symbol: 80,
  'Live gates': 72,
  'Carry contract': 120,
  Strategy: 130,
  Side: 54,
  'Entry order types': 116,
  'Open for': 56,
  Entry: 100,
  'Net exposure USD': 105,
  'Manual close': 112,
};
const outcomeGridDefaultColDef = {
  sortable: true,
  resizable: true,
  flex: 1,
  minWidth: 80,
};
const outcomeGridGetRowId = ({ data }: { data: OutcomeGridRow }) => data.rowId;
function sortClosedGridByCloseTime(api: GridApi<OutcomeGridRow>) {
  api.applyColumnState({
    state: [{ colId: 'closedAt', sort: 'desc', sortIndex: 0 }],
    defaultState: { sort: null },
  });
}
function keepLedgerGroupsTogether(nodes: IRowNode<OutcomeGridRow>[]) {
  const groups = new Map<string, IRowNode<OutcomeGridRow>[]>();
  for (const node of nodes) {
    const row = node.data;
    if (!row) continue;
    const key = row.rowId.startsWith('ledger-summary:')
      ? row.rowId.slice('ledger-summary:'.length)
      : row.strategy + ':' + (row.strategyInstanceId ?? '') + ':' + row.symbol;
    const group = groups.get(key) ?? [];
    group.push(node);
    groups.set(key, group);
  }
  const originalPosition = new Map(nodes.map((node, index) => [node, index]));
  const ordered = [...groups.values()]
    .sort((left, right) => {
      const leftSummary =
        left.find((node) => node.data?.rowId.startsWith('ledger-summary:')) ??
        left[0];
      const rightSummary =
        right.find((node) => node.data?.rowId.startsWith('ledger-summary:')) ??
        right[0];
      return (
        (originalPosition.get(leftSummary) ?? 0) -
        (originalPosition.get(rightSummary) ?? 0)
      );
    })
    .flatMap((group) => [
      ...group.filter((node) => node.data?.rowId.startsWith('ledger-summary:')),
      ...group.filter(
        (node) => !node.data?.rowId.startsWith('ledger-summary:'),
      ),
    ]);
  nodes.splice(0, nodes.length, ...ordered);
}
const sharedOutcomesModel = new AutoTraderOutcomesModel();
const dateLabel = (value: number) =>
  new Intl.DateTimeFormat(undefined, {
    year: '2-digit',
    month: 'short',
    day: 'numeric',
  }).format(value);
const utcDateLabel = (value: number) =>
  new Intl.DateTimeFormat('en-GB', {
    day: '2-digit',
    month: 'short',
    year: '2-digit',
    timeZone: 'UTC',
  })
    .format(value)
    .replace(' ', '-')
    .replace(' ', '-');
const durationLabel = (value: unknown) => {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0)
    return '—';
  const totalMinutes = Math.floor(value / 60_000);
  const days = Math.floor(totalMinutes / 1_440);
  const hours = Math.floor((totalMinutes % 1_440) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) return days + 'd ' + hours + 'h';
  if (hours > 0) return hours + 'h ' + minutes + 'm';
  if (totalMinutes > 0) return totalMinutes + 'm';
  return Math.floor(value / 1_000) + 's';
};
const openPnl = (row?: OutcomeGridRow) => {
  if (!row || row.status !== 'Open') return undefined;
  if (row.carryDetails) {
    const value = row.carryDetails.marked_net_pnl_usdt;
    return typeof value === 'number' && Number.isFinite(value)
      ? value
      : undefined;
  }
  if (row.markPrice === undefined) return undefined;
  const exitNotional = Math.abs(row.signedQuantity * row.markPrice);
  const grossPnl = (row.markPrice - row.entryPrice) * row.signedQuantity;
  const estimatedExitFee = exitNotional * row.estimatedExitFeeRate;
  const estimatedExitSlippage =
    (exitNotional * row.estimatedExitSlippageBps) / 10_000;
  return grossPnl + row.entryFees - estimatedExitFee - estimatedExitSlippage;
};
function AutoTraderOutcomesComponent({
  embedded = false,
  ticks = [],
  liveOnly = false,
  closedOnly = false,
}: {
  embedded?: boolean;
  ticks?: SymbolPriceTick[];
  liveOnly?: boolean;
  closedOnly?: boolean;
}) {
  const model = useMemo(() => sharedOutcomesModel, []);
  const state = useBehaviorSnapshot(model.state$);
  const outcomesGridApi = useRef<GridApi<OutcomeGridRow> | null>(null);
  const columnWidths = useRef(new Map<string, number>());
  const columnStateKey = `${OUTCOMES_COLUMN_STATE_KEY}:${liveOnly ? 'live' : closedOnly ? 'closed' : 'all'}`;
  const rememberColumnWidths = (api: GridApi<OutcomeGridRow>) => {
    for (const { colId, width } of api.getColumnState()) {
      if (width != null) columnWidths.current.set(colId, width);
    }
    try {
      localStorage.setItem(
        columnStateKey,
        JSON.stringify(api.getColumnState()),
      );
    } catch {
      // Keep the current grid usable when browser storage is unavailable.
    }
  };
  const restoreColumnWidths = (api: GridApi<OutcomeGridRow>) => {
    try {
      const saved = localStorage.getItem(columnStateKey);
      if (saved) {
        const parsed = JSON.parse(saved);
        if (Array.isArray(parsed)) {
          let restoredState = parsed;
          if (closedOnly) {
            const trailingHeaders = [
              'Entry',
              'Pre-fee P&L (USD)',
              'Fees (USD)',
              'Net USD',
            ];
            const trailingColumns = new Map<string, (typeof parsed)[number]>();
            restoredState = parsed.filter((columnState) => {
              const headerName = api
                .getColumn(columnState.colId)
                ?.getColDef().headerName;
              if (trailingHeaders.includes(String(headerName ?? ''))) {
                trailingColumns.set(String(headerName), columnState);
                return false;
              }
              return true;
            });
            restoredState.push(
              ...trailingHeaders
                .map((header) => trailingColumns.get(header))
                .filter((columnState) => columnState !== undefined),
            );
          }
          const widthCaps = closedOnly
            ? CLOSED_OUTCOMES_COLUMN_WIDTHS
            : liveOnly
              ? LIVE_OUTCOMES_COLUMN_WIDTHS
              : {};
          for (const columnState of restoredState) {
            const headerName = api
              .getColumn(columnState.colId)
              ?.getColDef().headerName;
            const cap = widthCaps[String(headerName ?? '')];
            if (typeof cap === 'number' && columnState.width > cap)
              columnState.width = cap;
          }
          api.applyColumnState({ state: restoredState, applyOrder: true });
        }
      }
    } catch {
      // Ignore invalid or unavailable saved grid state.
    }
    api.applyColumnState({
      state: [...columnWidths.current].map(([colId, width]) => {
        const headerName = api.getColumn(colId)?.getColDef().headerName;
        const cap = (
          closedOnly
            ? CLOSED_OUTCOMES_COLUMN_WIDTHS
            : liveOnly
              ? LIVE_OUTCOMES_COLUMN_WIDTHS
              : {}
        )[String(headerName ?? '')];
        return {
          colId,
          width: typeof cap === 'number' ? Math.min(width, cap) : width,
        };
      }),
    });
    for (const { colId, width } of api.getColumnState()) {
      if (width != null) columnWidths.current.set(colId, width);
    }
  };
  const [expandedLedgerGroups, setExpandedLedgerGroups] = useState<Set<string>>(
    () => new Set(),
  );
  useEffect(() => {
    void model.start();
    return () => model.stop();
  }, [model]);
  useEffect(() => {
    outcomesGridApi.current?.resetRowHeights();
  }, [state.confirmingCloseSymbols, state.closingSymbols]);
  const [now, setNow] = useState(Date.now);
  const [gatePosition, setGatePosition] = useState<OutcomeGridRow | null>(null);
  useEffect(() => {
    const timer = setInterval(() => {
      setNow(Date.now());
    }, 15_000);
    return () => clearInterval(timer);
  }, []);
  const marks = useMemo(
    () =>
      new Map(
        ticks
          .filter(
            (tick) =>
              Number.isFinite(tick.price) && now - tick.receivedAt < 60_000,
          )
          .map((tick) => [tick.symbol, tick.price]),
      ),
    [ticks, now],
  );
  const rowMarks = closedOnly ? undefined : marks;
  const rowSource = closedOnly ? state.closedLedgerRows : state.rows;
  const rows = useMemo<OutcomeGridRow[]>(() => {
    if (!closedOnly)
      return rowSource
        .filter((row) =>
          liveOnly
            ? row.status === 'Open'
            : !row.rowId.startsWith('ledger-summary:') &&
              !row.rowId.startsWith('ledger-trade:'),
        )
        .map((row) => ({
          ...row,
          markPrice:
            row.status === 'Open' && !row.carryDetails
              ? rowMarks?.get(row.symbol)
              : undefined,
        }));
    const visible: OutcomeGridRow[] = [];
    const groupByTradeKey = new Map(
      rowSource
        .filter((row) => row.rowId.startsWith('ledger-summary:'))
        .map((row) => [
          (row.strategyInstanceId ?? '') + ':' + row.symbol,
          row.rowId,
        ]),
    );
    for (const row of rowSource) {
      if (
        row.rowId.startsWith('ledger-summary:') ||
        row.rowId.startsWith('dated-carry:')
      )
        visible.push(row);
      else if (row.rowId.startsWith('ledger-trade:')) {
        const groupId = groupByTradeKey.get(
          (row.strategyInstanceId ?? '') + ':' + row.symbol,
        );
        if (groupId && expandedLedgerGroups.has(groupId)) visible.push(row);
      }
    }
    return visible;
  }, [rowSource, rowMarks, liveOnly, closedOnly, expandedLedgerGroups]);
  const loadedOutcomesTodayUsd = useMemo(
    () =>
      rowSource
        .filter(
          (row) =>
            row.rowId.startsWith('ledger-summary:') ||
            row.rowId.startsWith('dated-carry:'),
        )
        .reduce((sum, row) => sum + (row.todayRealizedUsd ?? 0), 0),
    [rowSource],
  );
  const closedRows = useMemo(
    () => (closedOnly ? [] : rows.filter((row) => row.status === 'Closed')),
    [rows, closedOnly],
  );
  const openRows = useMemo(
    () => (closedOnly ? [] : rows.filter((row) => row.status === 'Open')),
    [rows, closedOnly],
  );
  const liveColumnContext = useRef({ state, rows, now });
  liveColumnContext.current = { state, rows, now };
  const summary = useMemo(
    () => ({
      wins: closedRows.filter((row) => row.pnl > 0).length,
      losses: closedRows.filter((row) => row.pnl < 0).length,
      avg: closedRows.length
        ? closedRows.reduce(
            (sum, row) =>
              sum + (row.pnl / (row.quantity * row.entryPrice)) * 100,
            0,
          ) / closedRows.length
        : 0,
      openPnlByQuote: openRows.reduce<Record<string, number>>((totals, row) => {
        const pnl = openPnl(row);
        if (pnl !== undefined)
          totals[row.pnlQuoteCurrency] =
            (totals[row.pnlQuoteCurrency] ?? 0) + pnl;
        return totals;
      }, {}),
      markedOpenCount: openRows.filter((row) => openPnl(row) !== undefined)
        .length,
    }),
    [closedRows, openRows],
  );
  const columns = useMemo<ColDef<OutcomeGridRow>[]>(
    () => [
      {
        colId: 'net-vs-breakeven',
        headerName: 'Net vs breakeven',
        cellRenderer: ({ data }: { data?: OutcomeGridRow }) => {
          if (!data || data.status !== 'Open') return data?.status ?? '—';
          if (data.carryDetails) {
            const carry = data.carryDetails;
            const net = carry.marked_net_pnl_usdt;
            if (typeof net !== 'number' || !Number.isFinite(net))
              return (
                <div
                  className="auto-trader-carry-settlement"
                  title="At expiry, the spot leg is sold using TWAP over the settlement window and the future is cash-settled."
                >
                  {durationLabel(
                    Math.max(
                      0,
                      carry.expiry_ms - liveColumnContext.current.now,
                    ),
                  )}{' '}
                  · {utcDateLabel(carry.expiry_ms)} · NEXT SETTLEMENT
                </div>
              );
            const carryNotional = carry.quantity * carry.spot_entry_price;
            const carryReturnPct =
              carryNotional > 0 ? (net / carryNotional) * 100 : 0;
            const carryPosition = Math.max(
              10,
              Math.min(90, 50 + (carryReturnPct / 5) * 40),
            );
            const carryFillLeft = Math.min(50, carryPosition);
            const carryFillWidth = Math.abs(carryPosition - 50);
            const carryTone =
              net > 0 ? 'is-positive' : net < 0 ? 'is-negative' : 'is-flat';
            const spotMovePct =
              typeof carry.spot_mark_bid === 'number' &&
              carry.spot_entry_price > 0
                ? ((carry.spot_mark_bid - carry.spot_entry_price) /
                    carry.spot_entry_price) *
                  100
                : undefined;
            const futureMovePct =
              typeof carry.future_mark_ask === 'number' &&
              carry.future_entry_price > 0
                ? ((carry.future_mark_ask - carry.future_entry_price) /
                    carry.future_entry_price) *
                  100
                : undefined;
            const signedPct = (value: number | undefined) =>
              value === undefined
                ? '—'
                : (value >= 0 ? '+' : '−') + Math.abs(value).toFixed(2) + '%';
            const signedPp = (value: number | undefined) =>
              value === undefined
                ? '—'
                : (value >= 0 ? '+' : '−') + Math.abs(value).toFixed(2) + ' pp';
            const relativeMovePct =
              spotMovePct !== undefined && futureMovePct !== undefined
                ? spotMovePct - futureMovePct
                : undefined;
            const carryResultLabel =
              net > 0 ? 'Profit' : net < 0 ? 'Loss' : 'Breakeven';
            const carrySignalExit =
              durationLabel(
                Math.max(0, carry.expiry_ms - liveColumnContext.current.now),
              ) +
              ' · ' +
              utcDateLabel(carry.expiry_ms) +
              ' · NEXT SETTLEMENT';
            return (
              <div
                className="auto-trader-pnl-bar-cell auto-trader-carry-pnl"
                title="Estimated net P&L if both legs were closed now at the current spot bid and futures ask. Includes entry fees, estimated exit fees and slippage. Center is breakeven."
              >
                <div
                  className="auto-trader-exit-summary auto-trader-carry-summary"
                  aria-label="Settlement and carry details"
                >
                  <span
                    className="is-rebalance"
                    title="At expiry, the spot leg is sold using TWAP over the settlement window and the future is cash-settled."
                  >
                    <b>{carrySignalExit}</b>
                  </span>
                  <span>
                    <b>Spot</b> {signedPct(spotMovePct)} − <b>Future</b>{' '}
                    {signedPct(futureMovePct)} = {signedPp(relativeMovePct)}
                  </span>
                </div>
                <div
                  className="auto-trader-carry-bar-wrap"
                  aria-label={
                    'Net return ' +
                    carryReturnPct.toFixed(2) +
                    '%; red is loss, green is profit, center is breakeven'
                  }
                >
                  <div className="auto-trader-pnl-bar-track">
                    <span
                      className={'auto-trader-pnl-bar-fill ' + carryTone}
                      style={{
                        left: carryFillLeft + '%',
                        width: carryFillWidth + '%',
                      }}
                    />
                    <span
                      className="auto-trader-pnl-marker is-breakeven"
                      style={{ left: '50%' }}
                      title="Net breakeven"
                    />
                    <span
                      className="auto-trader-pnl-marker is-current"
                      style={{ left: carryPosition + '%' }}
                      title="Estimated close-now net P&L"
                    />
                  </div>
                </div>
                <div className="auto-trader-pnl-bar-label">
                  <strong className={carryTone}>
                    Close now · {carryResultLabel} ·{' '}
                    {(net >= 0 ? '+$' : '−$') + Math.abs(net).toFixed(3)} ·{' '}
                    {carryReturnPct >= 0 ? '+' : ''}
                    {carryReturnPct.toFixed(2)}%
                  </strong>
                </div>
              </div>
            );
          }
          const netQuote = openPnl(data);
          if (netQuote === undefined)
            return (
              <span className="auto-trader-pnl-bar-unavailable">
                Mark unavailable
              </span>
            );
          if (
            typeof data.quoteUsdRate !== 'number' ||
            !Number.isFinite(data.quoteUsdRate)
          )
            return (
              <span className="auto-trader-pnl-bar-unavailable">
                USD conversion unavailable
              </span>
            );
          const netUsd = netQuote * data.quoteUsdRate;
          const notional = data.quantity * data.entryPrice;
          const returnPct = notional > 0 ? (netQuote / notional) * 100 : 0;
          const positive = netUsd > 0;
          const hasStop =
            data.stopLossActive !== false &&
            typeof data.stopLossPercent === 'number' &&
            Number.isFinite(data.stopLossPercent) &&
            data.stopLossPercent > 0;
          const hasBtcRegimeExit = [
            'risk-adjusted-monthly-momentum',
            'risk-adjusted-trend-portfolio',
          ].includes(data.strategy);
          const btcSignal = hasBtcRegimeExit
            ? liveColumnContext.current.state.strategyDiagnostics.find(
                (diagnostic) =>
                  diagnostic.strategy === data.strategy &&
                  typeof diagnostic.btc_sma === 'number',
              )
            : undefined;
          const trendSignal =
            data.strategy === 'risk-adjusted-trend-portfolio'
              ? liveColumnContext.current.state.strategyDiagnostics
                  .find((diagnostic) => diagnostic.strategy === data.strategy)
                  ?.symbols.find((item) => item.symbol === data.symbol)
              : undefined;
          const trendWindows = trendSignal?.trend_return_windows ?? [];
          const trendMeanReturn = trendWindows.length
            ? trendWindows.reduce(
                (sum, window) => sum + window.return_percent,
                0,
              ) / trendWindows.length
            : undefined;
          const trendCurrentPrice = data.markPrice ?? trendSignal?.close;
          const trendPriceLabel =
            data.markPrice !== undefined ? 'Now ' : 'Latest close ';
          const trendReferencePrices = trendWindows
            .map(
              (window) =>
                ' · ' +
                window.days +
                'd ago ' +
                formatForSymbol(window.reference_close, data.symbol, 'price'),
            )
            .join('');
          const btcNow =
            marks.get('BTC-USDT') ??
            marks.get('BTCUSDT') ??
            btcSignal?.btc_close ??
            undefined;
          const isMonthlyMomentum =
            data.strategy === 'risk-adjusted-monthly-momentum';
          const monthlyLeaderDiagnostic = isMonthlyMomentum
            ? btcSignal?.symbols.find((item) => item.signal_active)
            : undefined;
          const monthlyLeader = monthlyLeaderDiagnostic?.symbol;
          const isRiskAdjustedTrend =
            data.strategy === 'risk-adjusted-trend-portfolio';
          const resultLabel =
            netUsd > 0 ? 'Profit' : netUsd < 0 ? 'Loss' : 'Breakeven';
          const pnlLabel =
            'Close now · ' +
            resultLabel +
            ' · ' +
            (netUsd >= 0 ? '+' : '−') +
            'USD ' +
            Math.abs(netUsd).toFixed(3) +
            ' · ' +
            (returnPct >= 0 ? '+' : '') +
            returnPct.toFixed(2) +
            '%';
          const trendDetail =
            'Asset ' +
            (trendCurrentPrice !== undefined
              ? trendPriceLabel.toLowerCase() +
                formatForSymbol(trendCurrentPrice, data.symbol, 'price')
              : 'price unavailable') +
            trendReferencePrices +
            (trendMeanReturn !== undefined
              ? ' · mean return ' +
                (trendMeanReturn >= 0 ? '+' : '') +
                trendMeanReturn.toFixed(2) +
                '%'
              : '') +
            ' · exit if BTC closes below SMA200 or the mean 10/20/40/80/160d return, from the last closed daily candle, is 0% or less.';
          const label = pnlLabel;
          const hasTarget =
            data.takeProfitActive !== false &&
            typeof data.takeProfitPercent === 'number' &&
            Number.isFinite(data.takeProfitPercent) &&
            data.takeProfitPercent > 0;
          const isBtcPosition =
            data.symbol === 'BTC-USDT' || data.symbol === 'BTCUSDT';
          const signalExitReturn =
            btcSignal && isBtcPosition && typeof btcSignal.btc_sma === 'number'
              ? (btcSignal.btc_sma / data.entryPrice - 1) * 100
              : undefined;
          const minReturn = Math.min(
            hasStop ? -data.stopLossPercent! : -5,
            signalExitReturn ?? Infinity,
          );
          const maxReturn = Math.max(
            hasTarget ? data.takeProfitPercent! : 5,
            signalExitReturn ?? -Infinity,
          );
          const positionForReturn = (value: number) =>
            Math.max(
              10,
              Math.min(
                90,
                10 + ((value - minReturn) / (maxReturn - minReturn)) * 80,
              ),
            );
          const signalExitPosition =
            signalExitReturn === undefined
              ? undefined
              : positionForReturn(signalExitReturn);
          const breakEvenPosition = positionForReturn(0);
          const currentPosition = positionForReturn(returnPct);
          const fillLeft = Math.min(breakEvenPosition, currentPosition);
          const fillWidth = Math.abs(currentPosition - breakEvenPosition);
          const stopPosition = hasStop
            ? positionForReturn(-data.stopLossPercent!)
            : undefined;
          const targetPosition = hasTarget
            ? positionForReturn(data.takeProfitPercent!)
            : undefined;
          const strategyDiagnostic =
            liveColumnContext.current.state.strategyDiagnostics.find(
              (diagnostic) => diagnostic.strategy === data.strategy,
            );
          const symbolDiagnostic = strategyDiagnostic?.symbols.find(
            (item) => item.symbol === data.symbol,
          );
          const currentAssetPrice = data.markPrice ?? symbolDiagnostic?.close;
          const distanceFromPriceLevel = (level: number | null | undefined) =>
            typeof level === 'number' &&
            level > 0 &&
            typeof currentAssetPrice === 'number'
              ? (currentAssetPrice / level - 1) * 100
              : undefined;
          const marketReturnFromEntry =
            data.entryPrice > 0 && typeof data.markPrice === 'number'
              ? (data.markPrice / data.entryPrice - 1) *
                (data.signedQuantity >= 0 ? 100 : -100)
              : undefined;
          const distanceFromEntry =
            data.entryPrice > 0 && typeof currentAssetPrice === 'number'
              ? (currentAssetPrice / data.entryPrice - 1) *
                (data.signedQuantity >= 0 ? 100 : -100)
              : undefined;
          const exitFacts: Array<{
            label: string;
            value: string;
            near?: boolean;
            tone?: string;
            detail?: string;
          }> = [];
          if (isMonthlyMomentum && distanceFromEntry !== undefined) {
            exitFacts.push({
              label: 'Since entry',
              value:
                (distanceFromEntry >= 0 ? '+' : '') +
                distanceFromEntry.toFixed(2) +
                '%',
              detail:
                'Entry ' +
                formatForSymbol(data.entryPrice, data.symbol, 'price') +
                ' · current ' +
                formatForSymbol(currentAssetPrice, data.symbol, 'price'),
              tone: distanceFromEntry > 0 ? 'is-positive' : undefined,
            });
          }
          if (data.entryOrderExpiresAt !== undefined) {
            const remaining = Math.max(
              0,
              data.entryOrderExpiresAt - liveColumnContext.current.now,
            );
            if (remaining > 0)
              exitFacts.push({
                label: 'Post-only entry',
                value:
                  durationLabel(remaining) +
                  ' left · expires ' +
                  new Date(data.entryOrderExpiresAt).toLocaleString(),
                tone: 'is-rebalance',
                detail:
                  'Expiry date and time of the still-active post-only entry order. A partial fill may remain open after the unfilled remainder expires.',
              });
          }
          const thresholdDistanceLabel = (distance: number) =>
            distance === 0
              ? 'at threshold'
              : distance > 0
                ? '+' + distance.toFixed(2) + '% above'
                : Math.abs(distance).toFixed(2) + '% below';
          if (hasStop && marketReturnFromEntry !== undefined) {
            const distance = data.stopLossPercent! + marketReturnFromEntry;
            exitFacts.push({
              label: 'Stop −' + data.stopLossPercent!.toFixed(2) + '%',
              value: distance <= 0 ? 'at/past' : distance.toFixed(2) + '% away',
              near: distance <= 0.5,
            });
          }
          if (hasTarget && marketReturnFromEntry !== undefined) {
            const distance = data.takeProfitPercent! - marketReturnFromEntry;
            exitFacts.push({
              label: 'TP +' + data.takeProfitPercent!.toFixed(2) + '%',
              value: distance <= 0 ? 'at/past' : distance.toFixed(2) + '% away',
              tone: distance <= 0.5 ? 'is-positive' : undefined,
            });
          }
          const btcExitDistance =
            typeof btcNow === 'number' &&
            btcNow > 0 &&
            typeof strategyDiagnostic?.btc_sma === 'number'
              ? (btcNow / strategyDiagnostic.btc_sma - 1) * 100
              : undefined;
          if (isRiskAdjustedTrend) {
            const nextDailyCheck = Date.UTC(
              new Date(liveColumnContext.current.now).getUTCFullYear(),
              new Date(liveColumnContext.current.now).getUTCMonth(),
              new Date(liveColumnContext.current.now).getUTCDate() + 1,
            );
            exitFacts.push({
              label:
                durationLabel(
                  Math.max(0, nextDailyCheck - liveColumnContext.current.now),
                ) +
                ' · ' +
                utcDateLabel(nextDailyCheck),
              value: '· NEXT DAILY REBALANCE CHECK',
              tone: 'is-rebalance',
              detail:
                'Exit signals use the latest closed daily candle. Target weights are adjusted daily only when drift exceeds 5%; this is the next expected check date, not a guaranteed trade.',
            });
            exitFacts.push({
              label: 'BTC SMA200 buffer',
              value:
                btcExitDistance === undefined
                  ? 'unavailable'
                  : btcExitDistance >= 0
                    ? '+' + btcExitDistance.toFixed(2) + '% buffer'
                    : Math.abs(btcExitDistance).toFixed(2) +
                      '% below exit threshold',
              near: btcExitDistance !== undefined && btcExitDistance <= 1,
              detail: 'Exit on a closed daily candle below BTC SMA200',
            });
            exitFacts.push({
              label: '5-window mean',
              value:
                trendMeanReturn === undefined
                  ? 'unavailable'
                  : trendMeanReturn === 0
                    ? 'at 0%'
                    : thresholdDistanceLabel(trendMeanReturn) + ' zero',
              near: trendMeanReturn !== undefined && trendMeanReturn <= 1,
              detail: 'Exit at 0% or below using the last closed daily candle',
            });
          } else if (isMonthlyMomentum) {
            const nextMonthlyRebalance = Date.UTC(
              new Date(liveColumnContext.current.now).getUTCFullYear(),
              new Date(liveColumnContext.current.now).getUTCMonth() + 1,
              1,
            );
            exitFacts.push({
              label:
                durationLabel(
                  Math.max(
                    0,
                    nextMonthlyRebalance - liveColumnContext.current.now,
                  ),
                ) +
                ' · ' +
                utcDateLabel(nextMonthlyRebalance),
              value: '· NEXT MONTHLY REBALANCE',
              tone: 'is-rebalance',
              detail:
                'The strategy evaluates the new monthly selection on the first daily scan after the UTC month begins, using the previous month’s final daily close. Exact scan time depends on data arrival.',
            });
            exitFacts.push({
              label: 'BTC SMA200 buffer',
              value:
                btcExitDistance === undefined
                  ? 'unavailable'
                  : btcExitDistance >= 0
                    ? '+' + btcExitDistance.toFixed(2) + '% buffer'
                    : Math.abs(btcExitDistance).toFixed(2) +
                      '% below exit threshold',
              near: btcExitDistance !== undefined && btcExitDistance <= 1,
            });
            const ownSmaDistance = distanceFromPriceLevel(
              symbolDiagnostic?.primary_level,
            );
            if (ownSmaDistance !== undefined)
              exitFacts.push({
                label: 'Own SMA100',
                value: thresholdDistanceLabel(ownSmaDistance),
                near: ownSmaDistance <= 1,
              });
            exitFacts.push({
              label: 'Leader',
              value: monthlyLeader
                ? monthlyLeader +
                  (typeof monthlyLeaderDiagnostic?.leader_gap_percent ===
                  'number'
                    ? ' · runner-up ' +
                      monthlyLeaderDiagnostic.leader_gap_percent.toFixed(1) +
                      '% behind'
                    : '')
                : 'none',
              detail:
                'Leader score gap uses the last completed monthly anchor. Rotation is evaluated at the next monthly signal.',
            });
          } else if (symbolDiagnostic) {
            if (data.strategy === 'rsi2-oversold-rebound') {
              const exitLevel = symbolDiagnostic.rsi_exit_level ?? 70;
              const rsi =
                symbolDiagnostic.primary_metric_unit === 'RSI'
                  ? symbolDiagnostic.primary_metric_value
                  : undefined;
              const distance =
                typeof rsi === 'number' ? exitLevel - rsi : undefined;
              exitFacts.push({
                label: 'RSI exit ' + exitLevel.toFixed(0),
                value:
                  distance === undefined
                    ? 'unavailable'
                    : distance <= 0
                      ? 'at/past'
                      : distance.toFixed(1) + ' points away',
                near: distance !== undefined && distance <= 5,
              });
            }
            if (data.strategy === 'rsi2-oversold-rebound') {
              const maximumHoldDays = symbolDiagnostic.maximum_hold_days ?? 5;
              const maximumHoldMs = maximumHoldDays * 86_400_000;
              const maximumHoldRemaining = Math.max(
                0,
                maximumHoldMs - (liveColumnContext.current.now - data.openedAt),
              );
              const maximumHoldDate = data.openedAt + maximumHoldMs;
              exitFacts.push({
                label: 'Max hold',
                value:
                  maximumHoldRemaining > 0
                    ? durationLabel(maximumHoldRemaining) +
                      ' left · ' +
                      dateLabel(maximumHoldDate)
                    : 'time limit reached',
                near: maximumHoldRemaining <= 86_400_000,
                detail:
                  'The rebound signal expires after ' +
                  maximumHoldDays +
                  ' daily candles; countdown is estimated from the position open time.',
              });
            }
            if (data.strategy === 'donchian-20-btc200-hold3') {
              const minimumHoldRemaining = Math.max(
                0,
                3 * 86_400_000 -
                  (liveColumnContext.current.now - data.openedAt),
              );
              exitFacts.push({
                label: '72h minimum hold',
                value:
                  minimumHoldRemaining > 0
                    ? durationLabel(minimumHoldRemaining) + ' locked'
                    : 'cleared',
                near: minimumHoldRemaining <= 3_600_000,
                detail:
                  'A signal exit waits for the 72-hour minimum hold to expire.',
              });
            }
            const primaryRule = symbolDiagnostic.primary_rule;
            const primaryIsPriceLevel =
              /own \d+-day sma|prior \d+-day high/i.test(primaryRule);
            if (primaryIsPriceLevel) {
              const distance = distanceFromPriceLevel(
                symbolDiagnostic.primary_level,
              );
              exitFacts.push({
                label: primaryRule,
                value:
                  distance === undefined
                    ? 'unavailable'
                    : thresholdDistanceLabel(distance),
                near: distance !== undefined && distance <= 1,
              });
            } else if (/return vs eligible assets/i.test(primaryRule)) {
              const leaderDiagnostic = strategyDiagnostic?.symbols.find(
                (item) => item.signal_active,
              );
              const leaderGap = leaderDiagnostic?.relative_strength_gap_pp;
              exitFacts.push({
                label: '90d leader',
                value: leaderDiagnostic
                  ? leaderDiagnostic.symbol +
                    (typeof leaderGap === 'number'
                      ? ' · runner-up ' + leaderGap.toFixed(2) + ' pp behind'
                      : '')
                  : 'none',
                detail:
                  'Leader gap is measured from the latest daily close; a different eligible leader triggers rotation.',
              });
            }
            if (
              symbolDiagnostic.secondary_rule &&
              /own \d+-day sma/i.test(symbolDiagnostic.secondary_rule) &&
              typeof symbolDiagnostic.secondary_level === 'number'
            ) {
              const distance = distanceFromPriceLevel(
                symbolDiagnostic.secondary_level,
              );
              exitFacts.push({
                label: symbolDiagnostic.secondary_rule,
                value:
                  distance === undefined
                    ? 'unavailable'
                    : thresholdDistanceLabel(distance),
                near: distance !== undefined && distance <= 1,
              });
            }
            if (
              strategyDiagnostic?.btc_gate_required &&
              btcExitDistance !== undefined
            )
              exitFacts.push({
                label: 'BTC SMA' + (strategyDiagnostic.btc_window_days ?? ''),
                value: thresholdDistanceLabel(btcExitDistance),
                near: btcExitDistance <= 1,
              });
          }
          if (exitFacts.length === 0)
            exitFacts.push({
              label: 'Signal exit',
              value: 'distance unavailable',
              detail:
                'This strategy exits on a signal change rather than a fixed price threshold',
            });
          return (
            <div
              className="auto-trader-pnl-bar-cell"
              title={
                label +
                '. Estimated net P&L if closed now at the current mark, after entry fees, estimated exit fees, and estimated adverse exit slippage' +
                (data.strategy === 'risk-adjusted-trend-portfolio'
                  ? '. ' + trendDetail
                  : '')
              }
            >
              <div
                className="auto-trader-exit-summary"
                aria-label="Exit distances"
              >
                {exitFacts.map((fact, index) => (
                  <span
                    key={fact.label + index}
                    className={
                      [fact.near && 'is-near', fact.tone]
                        .filter(Boolean)
                        .join(' ') || undefined
                    }
                    title={fact.detail ?? fact.label}
                  >
                    <b>{fact.label}</b> {fact.value}
                  </span>
                ))}
              </div>
              <div
                className="auto-trader-pnl-bar-track"
                aria-label={
                  'Net return ' +
                  returnPct.toFixed(2) +
                  '%; colored fill shows profit or loss, blue marker is breakeven'
                }
              >
                <span
                  className={
                    'auto-trader-pnl-bar-fill ' +
                    (positive
                      ? 'is-positive'
                      : netUsd < 0
                        ? 'is-negative'
                        : 'is-flat')
                  }
                  style={{ left: fillLeft + '%', width: fillWidth + '%' }}
                />
                <span
                  className="auto-trader-pnl-marker is-breakeven"
                  style={{ left: breakEvenPosition + '%' }}
                  title="Net breakeven"
                />
                <span
                  className="auto-trader-pnl-marker is-current"
                  style={{ left: currentPosition + '%' }}
                  title="Current net result"
                />
                {stopPosition !== undefined && (
                  <span
                    className="auto-trader-pnl-marker is-stop"
                    style={{ left: stopPosition + '%' }}
                    title={
                      'Stop loss −' + data.stopLossPercent?.toFixed(2) + '%'
                    }
                  />
                )}
                {targetPosition !== undefined && (
                  <span
                    className="auto-trader-pnl-marker is-target"
                    style={{ left: targetPosition + '%' }}
                    title={
                      'Take profit +' + data.takeProfitPercent?.toFixed(2) + '%'
                    }
                  />
                )}
                {signalExitPosition !== undefined && (
                  <span
                    className="auto-trader-pnl-marker is-signal-exit"
                    style={{ left: signalExitPosition + '%' }}
                    title={
                      'Signal exit: BTC 200-day average ' +
                      formatForSymbol(
                        btcSignal!.btc_sma!,
                        'BTC-USDT',
                        'price',
                      ) +
                      ' (' +
                      signalExitReturn!.toFixed(2) +
                      '% from entry)'
                    }
                  />
                )}
              </div>
              <span
                className={
                  'auto-trader-pnl-bar-label ' +
                  (positive
                    ? 'is-positive'
                    : netUsd < 0
                      ? 'is-negative'
                      : 'is-flat')
                }
              >
                {label}
              </span>
            </div>
          );
        },
        minWidth: 320,
        flex: 2,
      },
      { field: 'status', headerName: 'State', minWidth: 75 },
      {
        field: 'openedAt',
        headerName: 'Opened',
        valueFormatter: ({ value }) =>
          value ? new Date(value).toLocaleString() : '—',
        minWidth: 150,
      },
      {
        field: 'closedAt',
        headerName: 'Closed',
        valueFormatter: ({ value, data }) =>
          value
            ? new Date(value).toLocaleString()
            : data?.status === 'Partially closed'
              ? ''
              : '—',
        minWidth: 150,
      },
      {
        headerName: 'Gross MFE',
        colId: 'gross-mfe',
        valueGetter: ({ data }) =>
          data?.executablePricePathEvidence?.grossExecutableMfePercent,
        valueFormatter: ({ value }) => pct(value),
        minWidth: 90,
      },
      {
        headerName: 'Gross MAE',
        colId: 'gross-mae',
        valueGetter: ({ data }) =>
          data?.executablePricePathEvidence?.grossExecutableMaePercent,
        valueFormatter: ({ value }) => pct(value),
        minWidth: 90,
      },
      {
        headerName: 'Net MFE',
        colId: 'net-mfe',
        valueGetter: ({ data }) =>
          data?.executablePricePathEvidence?.netExecutableMfePercent,
        valueFormatter: ({ value, data }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? pct(value)
            : (data?.executablePricePathEvidence?.feeAdjustedMfeMaeStatus ??
              '—'),
        minWidth: 115,
      },
      {
        headerName: 'Net MAE',
        colId: 'net-mae',
        valueGetter: ({ data }) =>
          data?.executablePricePathEvidence?.netExecutableMaePercent,
        valueFormatter: ({ value, data }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? pct(value)
            : (data?.executablePricePathEvidence?.feeAdjustedMfeMaeStatus ??
              '—'),
        minWidth: 115,
      },
      {
        headerName: 'Extended path',
        colId: 'extended-path-status',
        valueGetter: ({ data }) => data?.extendedPathStatus ?? 'unavailable',
        cellRenderer: ({ data }: { data?: OutcomeGridRow }) => {
          const status = data?.extendedPathStatus ?? 'unavailable';
          const reasons = data?.extendedPathMissingReasons ?? [];
          const label = status[0].toUpperCase() + status.slice(1);
          const title = reasons.length ? reasons.join('; ') : label;
          return <span title={title}>{label}</span>;
        },
        minWidth: 105,
      },
      {
        headerName: 'Excursion source',
        colId: 'excursion-source',
        valueGetter: ({ data }) =>
          data?.executablePricePathEvidence?.source ?? 'unavailable',
        valueFormatter: ({ value }) =>
          value === 'persisted_canonical_summary'
            ? 'Persisted trade summary'
            : value === 'exit_audit_fallback'
              ? 'Exit audit fallback'
              : 'Unavailable',
        minWidth: 130,
      },
      { field: 'symbol', headerName: 'Symbol', minWidth: 100 },
      {
        headerName: 'Live gates',
        colId: 'live-gates',
        sortable: false,
        filter: false,
        minWidth: 84,
        maxWidth: 84,
        cellRenderer: ({ data }: { data?: OutcomeGridRow }) =>
          (liveOnly && data?.status === 'Open') ||
          (closedOnly &&
            data?.rowId.startsWith('ledger-summary:') &&
            data.source !== 'paper-carry') ? (
            <button
              type="button"
              className="auto-trader-parameters-button"
              onClick={() => setGatePosition(data)}
            >
              Gates
            </button>
          ) : null,
      },
      {
        headerName: 'Carry contract',
        valueGetter: ({ data }) =>
          data?.carryDetails
            ? data.carryDetails.future_symbol +
              ' · settles ' +
              new Date(data.carryDetails.expiry_ms).toLocaleDateString()
            : '',
        minWidth: 220,
      },
      {
        headerName: 'Open for',
        valueGetter: ({ data }) =>
          data?.status === 'Open'
            ? Math.max(0, liveColumnContext.current.now - data.openedAt)
            : undefined,
        valueFormatter: ({ value }) => durationLabel(value),
        minWidth: 95,
        maxWidth: 115,
        flex: 0,
      },
      {
        headerName: 'Manual close',
        colId: 'manual-close',
        sortable: false,
        filter: false,
        minWidth: 180,
        maxWidth: 190,
        flex: 0,
        suppressMouseEventHandling: ({ event }: { event: Event }) =>
          event.target instanceof Element &&
          Boolean(event.target.closest('button')),
        cellRenderer: ({ data }: { data?: OutcomeGridRow }) => {
          if (!liveOnly || !data || data.status !== 'Open') return null;
          const confirming =
            liveColumnContext.current.state.confirmingCloseSymbols.has(
              data.symbol,
            );
          const closing = liveColumnContext.current.state.closingSymbols.has(
            data.symbol,
          );
          if (data.carryDetails) {
            if (closing)
              return (
                <span className="auto-trader-close-progress">Closing…</span>
              );
            if (confirming)
              return (
                <div className="auto-trader-position-close-actions">
                  <span>Close both dated carry legs?</span>
                  <button
                    className="is-confirm"
                    type="button"
                    onClick={(event) => {
                      event.stopPropagation();
                      void model.confirmDatedCarryClose(
                        data.symbol,
                        data.carryDetails!.future_symbol,
                      );
                    }}
                  >
                    Confirm
                  </button>
                  <button
                    className="is-cancel"
                    type="button"
                    onClick={(event) => {
                      event.stopPropagation();
                      model.cancelClose(data.symbol);
                    }}
                  >
                    Cancel
                  </button>
                </div>
              );
            return (
              <button
                className="auto-trader-position-close-button"
                type="button"
                onClick={(event) => {
                  event.stopPropagation();
                  model.requestClose(data.symbol);
                }}
                title="Close the dated carry position at its latest market marks"
              >
                Close carry
              </button>
            );
          }
          const firstForSymbol = liveColumnContext.current.rows.find(
            (row) => row.status === 'Open' && row.symbol === data.symbol,
          );
          if (firstForSymbol && firstForSymbol.rowId !== data.rowId) {
            return (
              <span
                title={
                  'The close action for ' +
                  data.symbol +
                  ' closes all strategy lots for this symbol.'
                }
              >
                Same-symbol close above
              </span>
            );
          }
          if (closing)
            return <span className="auto-trader-close-progress">Closing…</span>;
          if (confirming)
            return (
              <div className="auto-trader-position-close-actions">
                <span>Close all {data.symbol} strategy lots?</span>
                <button
                  className="is-confirm"
                  type="button"
                  disabled={closing}
                  onClick={(event) => {
                    event.stopPropagation();
                    void model.confirmClose(data.symbol);
                  }}
                >
                  Confirm
                </button>
                <button
                  className="is-cancel"
                  type="button"
                  disabled={closing}
                  onClick={(event) => {
                    event.stopPropagation();
                    model.cancelClose(data.symbol);
                  }}
                >
                  Cancel
                </button>
              </div>
            );
          return (
            <button
              className="auto-trader-position-close-button"
              type="button"
              disabled={closing}
              title="Submit an IOC order to close the combined AutoTrader position for this symbol at available market liquidity"
              onClick={(event) => {
                event.stopPropagation();
                model.requestClose(data.symbol);
              }}
            >
              Close symbol
            </button>
          );
        },
      },
      {
        field: 'strategy',
        headerName: 'Strategy',
        valueFormatter: ({ value }) => strategyLabel(value),
        minWidth: 170,
      },
      {
        field: 'strategyInstanceId',
        headerName: 'Strategy instance ID',
        minWidth: 150,
      },
      { field: 'ledgerSource', headerName: 'Ledger source', minWidth: 100 },
      {
        field: 'ledgerOrderType',
        headerName: 'Trade type',
        headerTooltip:
          'Shows whether AutoTrader or an operator closed the strategy instance; otherwise shows the execution order type.',
        valueGetter: ({ data }) =>
          data?.ledgerTrade
            ? data.ledgerOrderType
            : data?.entryOrderTypes?.length
              ? data.entryOrderTypes
              : (data?.entryOrderType ?? data?.ledgerOrderType),
        valueFormatter: ({ value, data }) =>
          data?.manuallyClosed
            ? 'Manual close'
            : (Array.isArray(value) ? value : [value])
                .filter((item): item is string => typeof item === 'string')
                .map(entryOrderTypeLabel)
                .filter(Boolean)
                .filter((item, index, items) => items.indexOf(item) === index)
                .join(', ') || '—',
        minWidth: 88,
      },
      {
        field: 'source',
        headerName: 'Source',
        headerTooltip:
          'Entry selection path recorded by AutoTrader. Dated carry rows are paired paper positions.',
        valueFormatter: ({ value }) =>
          value === 'paper-carry'
            ? 'Paper carry'
            : value === 'scout'
              ? 'Scout'
              : value === 'exploratory'
                ? 'Exploratory'
                : value === 'strict'
                  ? 'Strict'
                  : 'Unknown',
        minWidth: 105,
      },
      {
        field: 'side',
        headerName: 'Side',
        valueFormatter: ({ value, data }) =>
          data?.carryDetails
            ? 'Long spot / short future'
            : typeof value === 'string'
              ? value.toUpperCase()
              : '—',
        minWidth: 150,
      },
      {
        field: 'entryOrderTypes',
        headerName: 'Entry order types',
        headerTooltip:
          'Distinct exchange order types used by entry fills for this position. VWAP/TWAP scheduled fills are represented by their marketable child execution type.',
        valueFormatter: ({ value }) =>
          Array.isArray(value) && value.length
            ? [...new Set(value.map(entryOrderTypeLabel).filter(Boolean))].join(
                ', ',
              ) || '—'
            : '—',
        minWidth: 140,
      },
      {
        field: 'quantity',
        headerName: 'Quantity',
        valueFormatter: ({ value, data }) =>
          data?.rowId.startsWith('ledger-today:')
            ? '—'
            : typeof value === 'number'
              ? value.toPrecision(6)
              : '—',
        minWidth: 100,
      },
      {
        field: 'feePercent',
        headerName: 'Fee %',
        headerTooltip:
          'Fees paid as a percentage of traded notional. Summary rows use total fees divided by total traded notional.',
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? value.toFixed(4) + '%'
            : '—',
        minWidth: 90,
      },
      {
        headerName: 'Remaining',
        valueGetter: ({ data }) =>
          data?.status === 'Partially closed'
            ? data.remainingQuantity
            : undefined,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? value.toPrecision(6) : '—',
        minWidth: 100,
      },
      {
        field: 'entryPrice',
        headerName: 'Entry',
        headerTooltip:
          'For paired carry, shows the spot and futures leg entry prices.',
        valueFormatter: ({ value, data }) =>
          data?.rowId.startsWith('ledger-today:')
            ? '—'
            : data?.carryDetails
              ? 'S ' +
                data.carryDetails.spot_entry_price.toPrecision(7) +
                ' / F ' +
                data.carryDetails.future_entry_price.toPrecision(7)
              : typeof value === 'number'
                ? value.toPrecision(7)
                : '—',
        minWidth: 190,
      },
      {
        field: 'markPrice',
        headerName: 'Mark',
        headerTooltip:
          'For dated carry, shows the current executable spot bid and futures ask used for its net liquidation estimate.',
        cellRenderer: ({
          value,
          data,
        }: {
          value?: number;
          data?: OutcomeGridRow;
        }) =>
          data?.carryDetails
            ? typeof data.carryDetails.spot_mark_bid === 'number' &&
              typeof data.carryDetails.future_mark_ask === 'number'
              ? 'S ' +
                data.carryDetails.spot_mark_bid.toPrecision(7) +
                ' / F ' +
                data.carryDetails.future_mark_ask.toPrecision(7)
              : '—'
            : typeof value === 'number'
              ? value.toPrecision(7)
              : '—',
        minWidth: 200,
      },
      {
        headerName: 'Net exposure USD',
        headerTooltip:
          'Absolute net position exposure at current executable marks, converted to USD. For paired carry, this is the absolute difference between long spot and short futures notionals.',
        valueGetter: ({ data }) => {
          if (
            data?.status !== 'Open' ||
            typeof data.quoteUsdRate !== 'number' ||
            !Number.isFinite(data.quoteUsdRate)
          )
            return undefined;
          if (data.carryDetails) {
            const spotPrice =
              data.carryDetails.spot_mark_bid ??
              data.carryDetails.spot_entry_price;
            const futurePrice =
              data.carryDetails.future_mark_ask ??
              data.carryDetails.future_entry_price;
            return Math.abs(
              data.quantity * (spotPrice - futurePrice) * data.quoteUsdRate,
            );
          }
          const price = data.markPrice ?? data.entryPrice;
          return Math.abs(data.signedQuantity * price * data.quoteUsdRate);
        },
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? money.format(value)
            : '—',
        minWidth: 112,
        maxWidth: 140,
      },
      {
        headerName: 'At stop (USD)',
        headerTooltip:
          'Estimated loss if the stop-loss threshold is reached, based on entry notional and converted to USD. Excludes fees and slippage.',
        valueGetter: ({ data }) => {
          if (
            data?.status !== 'Open' ||
            typeof data.stopLossPercent !== 'number' ||
            !Number.isFinite(data.stopLossPercent) ||
            data.stopLossPercent <= 0 ||
            typeof data.quoteUsdRate !== 'number' ||
            !Number.isFinite(data.quoteUsdRate)
          )
            return undefined;
          return (
            ((-Math.abs(data.quantity * data.entryPrice) *
              data.stopLossPercent) /
              100) *
            data.quoteUsdRate
          );
        },
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? usd.format(value)
            : '—',
        minWidth: 112,
        maxWidth: 135,
      },
      {
        headerName: 'At target (USD)',
        headerTooltip:
          'Estimated gain if the take-profit threshold is reached, based on entry notional and converted to USD. Excludes fees and slippage.',
        valueGetter: ({ data }) => {
          if (
            data?.status !== 'Open' ||
            typeof data.takeProfitPercent !== 'number' ||
            !Number.isFinite(data.takeProfitPercent) ||
            data.takeProfitPercent <= 0 ||
            typeof data.quoteUsdRate !== 'number' ||
            !Number.isFinite(data.quoteUsdRate)
          )
            return undefined;
          return (
            ((Math.abs(data.quantity * data.entryPrice) *
              data.takeProfitPercent) /
              100) *
            data.quoteUsdRate
          );
        },
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? usd.format(value)
            : '—',
        minWidth: 120,
        maxWidth: 145,
      },
      {
        headerName: 'Unrealized P&L (USD)',
        headerTooltip:
          'Current open P&L net of entry fees and estimated exit fees and adverse slippage.',
        valueGetter: ({ data }) => {
          const pnl = data?.status === 'Open' ? openPnl(data) : undefined;
          return pnl !== undefined &&
            typeof data?.quoteUsdRate === 'number' &&
            Number.isFinite(data.quoteUsdRate)
            ? pnl * data.quoteUsdRate
            : undefined;
        },
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? money.format(value)
            : '—',
        minWidth: 150,
      },
      {
        headerName: 'Pre-fee P&L (USD)',
        headerTooltip:
          'Closed trades show realized P&L before fees. Open positions show marked P&L before estimated exit fees and slippage.',
        valueGetter: ({ data }) => {
          if (!data) return undefined;
          if (data.status === 'Closed')
            return typeof data.netPnlUsd === 'number' &&
              Number.isFinite(data.netPnlUsd) &&
              typeof data.feesUsd === 'number' &&
              Number.isFinite(data.feesUsd)
              ? data.netPnlUsd + data.feesUsd
              : undefined;
          if (
            data.status === 'Open' &&
            !data.carryDetails &&
            data.markPrice !== undefined &&
            typeof data.quoteUsdRate === 'number' &&
            Number.isFinite(data.quoteUsdRate)
          )
            return (
              (data.markPrice - data.entryPrice) *
              data.signedQuantity *
              data.quoteUsdRate
            );
          return undefined;
        },
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? preciseUsd.format(value)
            : '—',
        minWidth: 155,
      },
      {
        headerName: 'Fees (USD)',
        headerTooltip:
          'Total entry and exit fees paid for a closed trade. Open positions show entry fees paid so far.',
        valueGetter: ({ data }) =>
          data?.ledgerTrade
            ? Math.abs(data.ledgerTrade.fee ?? data.entryFees)
            : data?.status === 'Open'
              ? Math.abs(data.entryFees)
              : data?.status === 'Closed'
                ? data.totalFees
                : undefined,
        valueFormatter: ({ data }) =>
          typeof data?.feesUsd === 'number' && Number.isFinite(data.feesUsd)
            ? preciseUsd.format(-Math.abs(data.feesUsd))
            : '—',
        minWidth: 150,
      },
      {
        headerName: 'Est. exit fee',
        valueGetter: ({ data }) =>
          data?.status === 'Open' && data.markPrice !== undefined
            ? Math.abs(data.signedQuantity * data.markPrice) *
              data.estimatedExitFeeRate
            : undefined,
        valueFormatter: ({ value, data }) =>
          typeof value === 'number'
            ? (data?.pnlQuoteCurrency ?? '') + ' ' + value.toFixed(4)
            : '—',
        minWidth: 120,
      },
      {
        headerName: 'Est. exit slippage',
        valueGetter: ({ data }) =>
          data?.status === 'Open' && data.markPrice !== undefined
            ? (Math.abs(data.signedQuantity * data.markPrice) *
                data.estimatedExitSlippageBps) /
              10_000
            : undefined,
        valueFormatter: ({ value, data }) =>
          typeof value === 'number'
            ? (data?.pnlQuoteCurrency ?? '') + ' ' + value.toFixed(4)
            : '—',
        minWidth: 135,
      },
      {
        headerName: 'Post-exit move',
        headerTooltip:
          'Signed price movement 30 minutes after a take-profit, stop-loss, or profit-protection exit. Positive values mean price continued in the original trade direction; negative values mean it reversed. Read this with the exit reason to judge the timing.',
        valueGetter: ({ data }) =>
          data?.status === 'Closed'
            ? data.postExitMissedReturnPercent
            : undefined,
        valueFormatter: ({ value, data }) => {
          if (typeof value !== 'number' || !Number.isFinite(value))
            return 'Pending';
          const quote = data?.pnlQuoteCurrency ?? '';
          const pnl = data?.postExitMissedPnlQuote;
          const amount =
            typeof pnl === 'number' && Number.isFinite(pnl)
              ? ` · ${quote} ${pnl >= 0 ? '+' : ''}${pnl.toFixed(4)}`
              : '';
          const best = data?.postExitBestReturnPercent;
          const worst = data?.postExitWorstReturnPercent;
          const range =
            typeof best === 'number' &&
            Number.isFinite(best) &&
            typeof worst === 'number' &&
            Number.isFinite(worst)
              ? ` · ${worst.toFixed(2)}…${best >= 0 ? '+' : ''}${best.toFixed(2)}% range`
              : '';
          return `${value >= 0 ? '+' : ''}${value.toFixed(2)}%${amount}${range}`;
        },
        cellClassRules: signed,
        minWidth: 190,
      },
      {
        field: 'netPnlUsd',
        headerName: 'Net USD',
        headerTooltip:
          'Total net realized P&L for this closed trade, including fees, converted to USD.',
        // The formatter emits a fixed number of fractional digits and an
        // explicit sign. Right alignment plus tabular digits keeps decimals
        // in one scan line without changing the value or sign color.
        cellClass: 'ag-right-aligned-cell',
        cellStyle: { fontVariantNumeric: 'tabular-nums' },
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? preciseUsd.format(value)
            : '—',
        minWidth: 145,
      },
      {
        headerName: 'Realized / open P&L (USD)',
        headerTooltip:
          'Realized closed-trade P&L or estimated open P&L converted from quote currency to USD.',
        valueGetter: ({ data }) =>
          data?.status === 'Open'
            ? openPnl(data) !== undefined &&
              typeof data.quoteUsdRate === 'number' &&
              Number.isFinite(data.quoteUsdRate)
              ? openPnl(data)! * data.quoteUsdRate
              : undefined
            : data?.netPnlUsd,
        cellClassRules: signed,
        valueFormatter: ({ value }) =>
          typeof value === 'number' && Number.isFinite(value)
            ? money.format(value)
            : '—',
        minWidth: 170,
      },
      { field: 'direction', headerName: 'Signal direction', minWidth: 110 },
      {
        field: 'strength',
        headerName: 'Strength',
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? (value * 100).toFixed(0) + '%' : '—',
        minWidth: 85,
      },
      {
        field: 'scout',
        headerName: 'Scout',
        valueFormatter: ({ value }) =>
          value === true ? 'Yes' : value === false ? 'No' : '—',
        minWidth: 75,
      },
      {
        headerName: 'Trend 1m',
        valueGetter: ({ data }) => data?.components.trend_1m_percent,
        valueFormatter: ({ value }) => pct(value),
        minWidth: 95,
      },
      {
        headerName: 'Trend 5m / vol',
        valueGetter: ({ data }) => data?.components.trend_5m_volatility_units,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? value.toFixed(2) + 'σ' : '—',
        minWidth: 110,
      },
      {
        headerName: 'Momentum 10s',
        valueGetter: ({ data }) => data?.components.momentum_10s_percent,
        valueFormatter: ({ value }) => pct(value),
        minWidth: 105,
      },
      {
        headerName: 'Trade flow',
        valueGetter: ({ data }) => data?.components.trade_flow_imbalance,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? (value * 100).toFixed(0) + '%' : '—',
        minWidth: 95,
      },
      {
        headerName: 'Book pressure',
        valueGetter: ({ data }) => data?.components.book_imbalance,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? (value * 100).toFixed(0) + '%' : '—',
        minWidth: 105,
      },
      {
        headerName: 'VWAP mispricing',
        valueGetter: ({ data }) => data?.components.mispricing_vs_vwap_bps,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? value.toFixed(1) + ' bps' : '—',
        minWidth: 120,
      },
      {
        headerName: 'Pressure / no move',
        valueGetter: ({ data }) => data?.components.pressure_without_price_move,
        valueFormatter: ({ value }) =>
          typeof value === 'number' ? (value * 100).toFixed(0) + '%' : '—',
        minWidth: 130,
      },
    ],
    [liveOnly, model],
  );
  const visibleColumns = useMemo(
    () =>
      liveOnly
        ? [
            'Symbol',
            'Live gates',
            'Carry contract',
            'Strategy',
            'Side',
            'Entry order types',
            'Open for',
            'Entry',
            'Net exposure USD',
            'Net vs breakeven',
            'Manual close',
          ].flatMap((headerName) =>
            columns
              .filter((column) => column.headerName === headerName)
              .map((column) => {
                const widths: Record<string, number> = {
                  ...LIVE_OUTCOMES_COLUMN_WIDTHS,
                };
                if (headerName === 'Net vs breakeven')
                  return { ...column, width: 420, minWidth: 360, flex: 1 };
                return {
                  ...column,
                  width: widths[headerName] ?? 100,
                  minWidth: widths[headerName] ?? 100,
                  maxWidth: widths[headerName] ?? 100,
                  flex: 0,
                };
              }),
          )
        : closedOnly
          ? [
              {
                headerName: '',
                width: 38,
                minWidth: 38,
                maxWidth: 38,
                sortable: false,
                resizable: false,
                cellRenderer: ({ data }: { data?: OutcomeGridRow }) => {
                  if (data?.source === 'paper-carry') return null;
                  if (!data?.rowId.startsWith('ledger-summary:'))
                    return (
                      <span
                        className="auto-trader-ledger-child-marker"
                        aria-hidden="true"
                      >
                        ↳
                      </span>
                    );
                  const expanded = expandedLedgerGroups.has(data.rowId);
                  return (
                    <button
                      type="button"
                      className="auto-trader-ledger-expander"
                      aria-label={
                        (expanded ? 'Hide' : 'Show') +
                        ' child trades for ' +
                        data.symbol
                      }
                      aria-expanded={expanded}
                      onClick={() =>
                        setExpandedLedgerGroups((current) => {
                          const next = new Set(current);
                          if (next.has(data.rowId)) next.delete(data.rowId);
                          else next.add(data.rowId);
                          return next;
                        })
                      }
                    >
                      {expanded ? '−' : '+'}
                    </button>
                  );
                },
              },
              ...columns
                .filter((column) =>
                  [
                    'Symbol',
                    'Live gates',
                    'Strategy',
                    'Source',
                    'Strategy instance ID',
                    'Trade type',
                    'Side',
                    'Quantity',
                    'Entry',
                    'Gross MFE',
                    'Gross MAE',
                    'Net MFE',
                    'Net MAE',
                    'Extended path',
                    'Excursion source',
                    'Pre-fee P&L (USD)',
                    'Fees (USD)',
                    'Net USD',
                    'Closed',
                  ].includes(String(column.headerName ?? '')),
                )
                .map((column) => {
                  const widths: Record<string, number> = {
                    ...CLOSED_OUTCOMES_COLUMN_WIDTHS,
                  };
                  const originalHeader =
                    column.headerName === 'Source'
                      ? 'Entry mode'
                      : String(column.headerName ?? '');
                  const width = widths[originalHeader] ?? 100;
                  return {
                    ...column,
                    ...(originalHeader === 'Entry mode'
                      ? { headerName: 'Entry mode' }
                      : {}),
                    sortable: originalHeader === 'Closed',
                    ...(originalHeader === 'Closed'
                      ? { sort: 'desc' as const, sortIndex: 0 }
                      : {}),
                    ...(originalHeader === 'Closed'
                      ? { headerName: 'Trade time' }
                      : {}),
                    width,
                    minWidth: width,
                    maxWidth: width,
                    flex: 0,
                  };
                }),
            ]
          : columns.filter(
              (column) =>
                !['strategyInstanceId', 'ledgerSource'].includes(
                  String(column.field ?? ''),
                ),
            ),
    [closedOnly, columns, expandedLedgerGroups, liveOnly],
  );
  const gridColumns = useMemo(
    () =>
      visibleColumns.map((column, index) =>
        closedOnly
          ? { ...column, flex: 0 }
          : liveOnly
            ? column
            : index === visibleColumns.length - 1
              ? { ...column, flex: 1, maxWidth: undefined }
              : column,
      ),
    [closedOnly, visibleColumns],
  );
  return (
    <section
      className={
        embedded
          ? 'auto-trader-outcomes-embedded'
          : 'feed-section signal-info-panel'
      }
      aria-label={
        liveOnly ? 'Live AutoTrader positions' : 'AutoTrader position outcomes'
      }
    >
      {!embedded && (
        <FeedToolbar
          title={
            liveOnly
              ? 'AutoTrader live positions'
              : closedOnly
                ? 'AutoTrader closed positions'
                : 'AutoTrader positions & outcomes'
          }
        />
      )}
      {!liveOnly && !closedOnly && (
        <p className="signal-info-note">
          {openRows.length} open positions · {summary.markedOpenCount}/
          {openRows.length} marked · indicative open P&amp;L{' '}
          {summary.markedOpenCount
            ? Object.entries(summary.openPnlByQuote)
                .map(
                  ([quote, value]) =>
                    quote + ' ' + (value >= 0 ? '+' : '') + value.toFixed(4),
                )
                .join(' · ')
            : 'unavailable'}{' '}
          · {summary.wins} closed winners · {summary.losses} closed losers ·{' '}
          {summary.avg.toFixed(3)}% average closed return. Open marks use the
          latest price tick and net out signed entry fees, estimated exit fees,
          and estimated adverse exit slippage based on AutoTrader fills for that
          symbol; closed P&amp;L uses audited realized values. Signal values
          show the recorded entry decision, not proof of causation.
        </p>
      )}
      {closedOnly && (
        <p className="signal-info-note">
          Today’s realized P&amp;L by strategy instance · closed rows show total
          net per trade · total {preciseUsd.format(loadedOutcomesTodayUsd)}.
          Expand an instance to see today’s individual fills. Totals use the
          same UTC-day ledger calculation as Realized today.
        </p>
      )}
      {state.error && <div className="positions-error">{state.error}</div>}
      {!state.loading && state.learningSummaryStatus === 'unavailable' && (
        <div className="positions-error" role="status">
          Learning summary unavailable. Check that the Learning service is
          running and reachable.
        </div>
      )}
      {!state.loading && state.learningSummaryStatus === 'empty' && (
        <p className="signal-info-note" role="status">
          No Learning outcomes were recorded in the last 7 days.
        </p>
      )}
      {!closedOnly && (
        <div
          className={
            'auto-trader-pnl-marker-legend' + (liveOnly ? ' is-compact' : '')
          }
          aria-label="Position bar marker key"
        >
          <span>
            <i className="is-current" />
            Now
          </span>
          <span>
            <i className="is-breakeven" />
            BE
          </span>
          <span>
            <i className="is-signal-exit" />
            Signal
          </span>
          <span className="is-stop">SL</span>
          <span className="is-target">TP</span>
        </div>
      )}
      {closedOnly && state.hasOlderLedgerTrades && (
        <button
          type="button"
          className="auto-trader-audit-more"
          disabled={state.loadingOlderLedgerTrades}
          onClick={() => void model.loadOlderLedgerTrades()}
        >
          {state.loadingOlderLedgerTrades
            ? 'Loading today’s fills…'
            : 'Load more today’s fills'}
        </button>
      )}
      {!liveOnly && !closedOnly && state.auditCursor != null && (
        <button
          type="button"
          className="auto-trader-audit-more"
          disabled={state.loadingOlderAudit}
          onClick={() => void model.loadOlderAudit()}
        >
          {state.loadingOlderAudit
            ? 'Loading older history…'
            : 'Load older history'}
        </button>
      )}
      <div
        className={
          'data-grid-wrap signal-info-grid' +
          (liveOnly
            ? ' auto-trader-live-position-grid'
            : closedOnly
              ? ' auto-trader-ledger-grid'
              : '')
        }
      >
        <AgGridReact<OutcomeGridRow>
          rowData={rows}
          columnDefs={gridColumns}
          onGridReady={(event) => {
            outcomesGridApi.current = event.api;
            rememberColumnWidths(event.api);
            if (closedOnly) sortClosedGridByCloseTime(event.api);
          }}
          onColumnResized={({ api, finished }) => {
            if (finished) rememberColumnWidths(api);
          }}
          onColumnMoved={({ api, finished }) => {
            if (finished) rememberColumnWidths(api);
          }}
          onColumnVisible={({ api }) => rememberColumnWidths(api)}
          onColumnPinned={({ api }) => rememberColumnWidths(api)}
          onSortChanged={({ api }) => rememberColumnWidths(api)}
          onNewColumnsLoaded={({ api }) => restoreColumnWidths(api)}
          getRowId={outcomeGridGetRowId}
          maintainColumnOrder
          getRowHeight={() => (closedOnly ? 30 : liveOnly ? 52 : 48)}
          getRowClass={({ data }) =>
            data?.rowId.startsWith('ledger-summary:')
              ? 'auto-trader-closed-position-row auto-trader-ledger-summary-row'
              : data?.rowId.startsWith('ledger-trade:')
                ? 'auto-trader-closed-position-row auto-trader-ledger-child-row'
                : data?.status === 'Open'
                  ? 'auto-trader-open-position-row'
                  : 'auto-trader-closed-position-row'
          }
          defaultColDef={outcomeGridDefaultColDef}
          postSortRows={
            closedOnly
              ? ({ nodes }) => keepLedgerGroupsTogether(nodes)
              : undefined
          }
          theme={theme}
          domLayout={closedOnly || liveOnly ? 'normal' : 'autoHeight'}
          rowHeight={closedOnly ? 30 : liveOnly ? 52 : 48}
          headerHeight={closedOnly || liveOnly ? 24 : 28}
        />
      </div>
      {!liveOnly && !state.loading && rows.length === 0 && !state.error && (
        <p className="positions-empty">
          {closedOnly
            ? 'No AutoTrader position-ledger trades are available yet.'
            : 'No open AutoTrader positions or fully closed audited trades are available yet.'}
        </p>
      )}
      {gatePosition &&
        (() => {
          const entryDecision = gatePosition.entryStrategyDecision;
          const exitDecision = gatePosition.latestStrategyEvaluation;
          const gateNumber = (value: number | null | undefined, digits = 4) =>
            typeof value === 'number' && Number.isFinite(value)
              ? value.toLocaleString(undefined, {
                  maximumFractionDigits: digits,
                })
              : '—';
          const componentLabel = (name: string) =>
            name
              .split('_')
              .map((part) =>
                part ? part[0].toUpperCase() + part.slice(1) : part,
              )
              .join(' ');
          const floorKeyByComponent: Record<string, string> = {
            momentum_10s_percent: 'minimum_momentum_floor',
            trade_flow_imbalance: 'minimum_flow_imbalance_floor',
            book_imbalance: 'minimum_book_imbalance_floor',
            mispricing_vs_vwap_bps: 'minimum_vwap_dislocation_bps_floor',
            pressure_without_price_move: 'minimum_absorption_pressure_floor',
          };
          const directionAdjusted = (name: string, value: number) => {
            const short = ['SHORT', 'SELL', 'BEARISH'].includes(
              (
                gatePosition.signalDirection ?? gatePosition.direction
              ).toUpperCase(),
            );
            return name === 'pressure_without_price_move'
              ? (short ? 1 : -1) * value
              : (short ? -1 : 1) * value;
          };
          const componentMargin = (orientedValue: number, floor: number) => {
            const excess = orientedValue - floor;
            if (floor === 0)
              return ` · ${excess >= 0 ? '+' : ''}${gateNumber(excess)} above floor`;
            return ` · ${excess >= 0 ? '+' : ''}${gateNumber((excess / Math.abs(floor)) * 100, 1)}% above floor`;
          };
          const strategyGateComponents: Record<string, string[]> = {
            'live-momentum': ['momentum_10s_percent'],
            'live-trade-flow': ['trade_flow_imbalance'],
            'live-order-book': ['book_imbalance'],
            'live-vwap-dislocation': ['mispricing_vs_vwap_bps'],
            'live-absorption-pressure': ['pressure_without_price_move'],
          };
          const gateComponents =
            strategyGateComponents[gatePosition.strategy] ?? [];
          const liveGateRows = gateComponents.flatMap((name) => {
            const value = gatePosition.components[name];
            const floorKey = floorKeyByComponent[name];
            const floor = floorKey
              ? gatePosition.components[floorKey]
              : undefined;
            if (typeof value !== 'number' || typeof floor !== 'number')
              return [];
            const orientedValue = directionAdjusted(name, value);
            const passed =
              name === 'momentum_10s_percent'
                ? orientedValue > floor
                : orientedValue >= floor;
            return [
              {
                label: componentLabel(name),
                passed,
                detail: `Entry value: ${gateNumber(value)} · direction-adjusted: ${gateNumber(orientedValue)} ${orientedValue >= floor ? '≥' : '<'} floor ${gateNumber(floor)}${componentMargin(orientedValue, floor)}`,
              },
            ];
          });
          const gateRows = [
            ...liveGateRows,
            ...(entryDecision?.btc_gate_required
              ? [
                  {
                    label: `BTC ${entryDecision.btc_window_days ?? ''}-day SMA trend`,
                    passed: entryDecision.btc_gate_passed,
                    detail: `BTC close ${gateNumber(entryDecision.btc_close, 2)} · required floor (SMA): ${gateNumber(entryDecision.btc_sma, 2)}`,
                  },
                ]
              : []),
            ...(entryDecision?.primary_rule
              ? [
                  {
                    label: `Primary: ${entryDecision.primary_rule}`,
                    passed: entryDecision.primary_passed,
                    detail: `Floor: ${gateNumber(entryDecision.primary_level)} ${entryDecision.primary_metric_unit ?? ''} · measured: ${gateNumber(entryDecision.primary_metric_value)} ${entryDecision.primary_metric_unit ?? ''} · distance ${gateNumber(entryDecision.primary_distance_percent, 2)}%`,
                  },
                  ...(entryDecision.secondary_rule
                    ? [
                        {
                          label: `Secondary: ${entryDecision.secondary_rule}`,
                          passed: entryDecision.secondary_passed,
                          detail: `Floor: ${gateNumber(entryDecision.secondary_level)} · distance ${gateNumber(entryDecision.secondary_distance_percent, 2)}%`,
                        },
                      ]
                    : []),
                  {
                    label: 'Entry decision',
                    passed: true,
                    detail:
                      'Strategy entry was accepted with this recorded gate evidence',
                  },
                ]
              : []),
          ];
          const entryContextRows = [
            ...Object.entries(gatePosition.components)
              .filter(
                ([name, value]) =>
                  typeof value === 'number' &&
                  Number.isFinite(value) &&
                  !name.startsWith('minimum_') &&
                  !name.endsWith('_floor'),
              )
              .map(([name, value]) => ({
                label: componentLabel(name),
                detail: `Recorded signal value: ${gateNumber(value)}`,
              })),
            ...(typeof entryDecision?.observed_close === 'number'
              ? [
                  {
                    label: 'Asset close at evaluation',
                    detail: formatForSymbol(
                      entryDecision.observed_close,
                      gatePosition.symbol,
                      'price',
                    ),
                  },
                ]
              : []),
            ...(entryDecision?.trend_return_windows ?? []).map((window) => ({
              label: `${window.days}-day asset return`,
              detail: `${window.return_percent >= 0 ? '+' : ''}${gateNumber(window.return_percent, 2)}% · reference close ${formatForSymbol(window.reference_close, gatePosition.symbol, 'price')}`,
            })),
            ...(typeof entryDecision?.primary_metric_value === 'number' &&
            entryDecision.primary_metric_unit
              ? [
                  {
                    label: `Entry metric (${entryDecision.primary_metric_unit})`,
                    detail: `Recorded value: ${gateNumber(entryDecision.primary_metric_value)}`,
                  },
                ]
              : []),
            ...(typeof entryDecision?.cross_sectional_metric_value === 'number'
              ? [
                  {
                    label: 'Cross-sectional ranking metric',
                    detail: `Recorded value ${gateNumber(entryDecision.cross_sectional_metric_value)}${typeof entryDecision.cross_sectional_threshold === 'number' ? ` · threshold ${gateNumber(entryDecision.cross_sectional_threshold)}` : ''}`,
                  },
                ]
              : []),
            ...(typeof entryDecision?.strategy_order_size_multiplier ===
            'number'
              ? [
                  {
                    label: 'Target allocation weight',
                    detail: `${gateNumber(entryDecision.strategy_order_size_multiplier * 100, 2)}% at entry evaluation`,
                  },
                ]
              : []),
          ];
          const positionStillOpen =
            gatePosition.status === 'Open' ||
            gatePosition.status === 'Partially closed';
          const carry = gatePosition.carryDetails;
          const exitStatus = (reason: string, active?: boolean) => {
            if (positionStillOpen)
              return active === false ? 'Inactive' : 'Armed';
            if (gatePosition.exitReason === reason) return 'Triggered · closed';
            return gatePosition.exitReason
              ? 'Not triggered'
              : 'Exit reason unavailable';
          };
          const exitRows = carry
            ? [
                {
                  label: 'Expiry settlement',
                  status:
                    carry.settlement_price != null
                      ? 'Settled'
                      : positionStillOpen
                        ? 'Pending'
                        : 'Settlement details unavailable',
                  detail:
                    carry.settlement_price != null
                      ? `Settlement ${gateNumber(carry.settlement_price, 6)} · source ${carry.settlement_source ?? 'unavailable'}${carry.spot_exit_twap != null ? ` · spot exit TWAP ${gateNumber(carry.spot_exit_twap, 6)}` : ''}`
                      : `Contract expiry: ${new Date(carry.expiry_ms).toLocaleString()}`,
                },
              ]
            : [
                ...(gatePosition.stopLossPercent !== undefined ||
                gatePosition.exitReason === 'stop-loss'
                  ? [
                      {
                        label: 'Stop loss',
                        status: exitStatus(
                          'stop-loss',
                          gatePosition.stopLossActive,
                        ),
                        detail:
                          gatePosition.stopLossPercent === undefined
                            ? 'Loss threshold unavailable'
                            : `Net return trigger: −${gateNumber(gatePosition.stopLossPercent, 2)}%`,
                      },
                    ]
                  : []),
                ...(gatePosition.takeProfitPercent !== undefined ||
                gatePosition.exitReason === 'take-profit'
                  ? [
                      {
                        label: 'Take profit',
                        status: exitStatus(
                          'take-profit',
                          gatePosition.takeProfitActive,
                        ),
                        detail:
                          gatePosition.takeProfitPercent === undefined
                            ? 'Profit threshold unavailable'
                            : `Net return trigger: +${gateNumber(gatePosition.takeProfitPercent, 2)}%`,
                      },
                    ]
                  : []),
                ...(gatePosition.exitReason &&
                !['stop-loss', 'take-profit', 'profit-protection'].includes(
                  gatePosition.exitReason,
                )
                  ? [
                      {
                        label: 'Other exit',
                        status: `Triggered · ${gatePosition.exitReason}`,
                        detail: 'Recorded exit reason',
                      },
                    ]
                  : []),
                ...(gatePosition.exitReason === 'profit-protection'
                  ? (() => {
                      const protection = gatePosition.profitProtection;
                      const activation = protection?.activationPercent;
                      const peak = protection?.peakReturnPercent;
                      const giveback = protection?.givebackPercent;
                      const minimumLock = protection?.minimumLockPercent;
                      const exitReturn = protection?.exitReturnPercent;
                      const floor =
                        typeof peak === 'number' &&
                        typeof giveback === 'number' &&
                        typeof minimumLock === 'number'
                          ? Math.max(peak - giveback, minimumLock)
                          : undefined;
                      return [
                        {
                          label: 'Profit protection',
                          status: 'Triggered · profit protected',
                          detail:
                            typeof peak === 'number' &&
                            typeof floor === 'number'
                              ? `Activated at +${gateNumber(activation, 3)}% · peak +${gateNumber(peak, 3)}% · lock floor +${gateNumber(floor, 3)}% (peak minus ${gateNumber(giveback!, 3)} pp, minimum lock +${gateNumber(minimumLock!, 3)}%)${typeof exitReturn === 'number' ? ` · exit return ${exitReturn >= 0 ? '+' : ''}${gateNumber(exitReturn, 3)}%` : ''}`
                              : 'Trailing net-return rule triggered after a peak profit; detailed threshold values were not retained.',
                        },
                      ];
                    })()
                  : []),
              ];
          const exitTrendWindows = exitDecision?.trend_return_windows ?? [];
          const exitTrendMeanReturn = exitTrendWindows.length
            ? exitTrendWindows.reduce(
                (sum, window) => sum + window.return_percent,
                0,
              ) / exitTrendWindows.length
            : undefined;
          const trendExitRows =
            gatePosition.strategy === 'risk-adjusted-trend-portfolio'
              ? [
                  {
                    label: 'BTC trend floor',
                    status:
                      typeof exitDecision?.btc_close === 'number' &&
                      typeof exitDecision.btc_sma === 'number'
                        ? exitDecision.btc_close <= exitDecision.btc_sma
                          ? 'Triggered · next daily check'
                          : 'Not triggered'
                        : 'Unavailable',
                    detail:
                      typeof exitDecision?.btc_close === 'number' &&
                      typeof exitDecision.btc_sma === 'number'
                        ? `Exit if BTC closes below its ${exitDecision.btc_window_days ?? 200}-day SMA · latest closed close ${gateNumber(exitDecision.btc_close, 2)} · SMA ${gateNumber(exitDecision.btc_sma, 2)} · ${gateNumber((exitDecision.btc_close / exitDecision.btc_sma) * 100 - 100, 2)}% from floor`
                        : 'BTC close or SMA is unavailable',
                  },
                  {
                    label: 'Asset trend mean',
                    status:
                      exitTrendWindows.length > 0 &&
                      exitTrendMeanReturn !== undefined
                        ? exitTrendMeanReturn <= 0
                          ? 'Triggered · next daily check'
                          : 'Not triggered'
                        : 'Unavailable',
                    detail:
                      exitTrendWindows.length > 0 &&
                      exitTrendMeanReturn !== undefined
                        ? `Exit if mean return across ${exitTrendWindows.map((window) => window.days).join('/')}-day windows is 0% or less · current mean ${exitTrendMeanReturn >= 0 ? '+' : ''}${exitTrendMeanReturn.toFixed(2)}% · ${Math.abs(exitTrendMeanReturn).toFixed(2)} percentage points ${exitTrendMeanReturn > 0 ? 'above' : 'below'} trigger`
                        : 'Daily trend return windows are unavailable',
                  },
                ]
              : [];
          return (
            <div
              className="auto-trader-gates-backdrop"
              role="presentation"
              onMouseDown={(event) => {
                if (event.target === event.currentTarget) setGatePosition(null);
              }}
            >
              <section
                className="auto-trader-gates-popup"
                role="dialog"
                aria-modal="true"
                aria-label={`${gatePosition.strategy} live gates`}
              >
                <header>
                  <h2>
                    {strategyLabel(gatePosition.strategy)} ·{' '}
                    {gatePosition.symbol}
                  </h2>
                  <button
                    type="button"
                    aria-label="Close"
                    onClick={() => setGatePosition(null)}
                  >
                    ×
                  </button>
                </header>
                <p>
                  {carry
                    ? 'Dated carry entry details'
                    : 'Strategy gate evidence recorded at entry'}
                </p>
                <ul>
                  <li>
                    <strong>Recorded</strong>
                    <span>Time in market</span>
                    <small>
                      {durationLabel(
                        Math.max(
                          0,
                          (gatePosition.closedAt ?? Date.now()) -
                            gatePosition.openedAt,
                        ),
                      )}
                      {gatePosition.status === 'Open' ||
                      gatePosition.status === 'Partially closed'
                        ? ' · ongoing'
                        : ''}
                    </small>
                  </li>
                  {!positionStillOpen && (
                    <li>
                      <strong>Closed</strong>
                      <span>Exit reason</span>
                      <small>
                        {gatePosition.exitReason
                          ? gatePosition.exitReason
                              .replace(/[-_]+/g, ' ')
                              .replace(/\b\w/g, (letter) =>
                                letter.toUpperCase(),
                              )
                          : 'Unavailable in recorded exit data'}
                      </small>
                    </li>
                  )}
                </ul>
                {!carry && (
                  <>
                    <details className="auto-trader-gate-parameters">
                      <summary>Strategy parameters used</summary>
                      {entryDecision?.strategy_parameters &&
                      Object.keys(entryDecision.strategy_parameters).length ? (
                        <ul>
                          {Object.entries(entryDecision.strategy_parameters)
                            .sort(([left], [right]) =>
                              left.localeCompare(right),
                            )
                            .map(([key, value]) => (
                              <li key={key}>
                                <strong>Used</strong>
                                <span>{componentLabel(key)}</span>
                                <small>{gateNumber(value, 6)}</small>
                                <strong>Base</strong>
                                <span>Default · Δ vs base</span>
                                {(() => {
                                  const base =
                                    state.strategyParameterDefaults[
                                      `${gatePosition.strategy}:${gatePosition.symbol}`
                                    ]?.[key];
                                  if (
                                    typeof base !== 'number' ||
                                    typeof value !== 'number'
                                  )
                                    return <small>Base unavailable</small>;
                                  const delta = value - base;
                                  return (
                                    <small>
                                      {gateNumber(base, 6)} ·{' '}
                                      <span
                                        className={
                                          delta > 0
                                            ? 'auto-trader-gate-delta-positive'
                                            : delta < 0
                                              ? 'auto-trader-gate-delta-negative'
                                              : 'auto-trader-gate-delta-zero'
                                        }
                                      >
                                        {delta > 0 ? '+' : ''}
                                        {gateNumber(delta, 6)}
                                      </span>
                                    </small>
                                  );
                                })()}
                              </li>
                            ))}
                        </ul>
                      ) : (
                        <p>
                          Parameters used at entry were not retained for this
                          position.
                        </p>
                      )}
                    </details>
                    <h3>Entry signal context</h3>
                    <p>
                      Recorded signal values available when this position was
                      opened; these provide context and are not additional
                      gates.
                    </p>
                    {entryContextRows.length ? (
                      <ul>
                        {entryContextRows.map((row) => (
                          <li key={row.label}>
                            <strong>Recorded</strong>
                            <span>{row.label}</span>
                            <small>{row.detail}</small>
                          </li>
                        ))}
                      </ul>
                    ) : (
                      <p>
                        Entry signal context was not retained for this position.
                      </p>
                    )}
                  </>
                )}
                {carry ? (
                  <ul>
                    <li>
                      <strong>Paired</strong>
                      <span>Spot long / futures short</span>
                      <small>
                        {carry.spot_symbol} · spot entry{' '}
                        {gateNumber(carry.spot_entry_price, 6)}
                      </small>
                    </li>
                    <li>
                      <strong>Paired</strong>
                      <span>Futures leg</span>
                      <small>
                        {carry.future_symbol} · futures entry{' '}
                        {gateNumber(carry.future_entry_price, 6)}
                      </small>
                    </li>
                    <li>
                      <strong>Recorded</strong>
                      <span>Entry basis</span>
                      <small>
                        {gateNumber(
                          (carry.future_entry_price / carry.spot_entry_price -
                            1) *
                            100,
                          3,
                        )}
                        % · expires {new Date(carry.expiry_ms).toLocaleString()}
                      </small>
                    </li>
                  </ul>
                ) : gateRows.length ? (
                  <ul>
                    {gateRows.map((gate) => (
                      <li key={gate.label}>
                        <strong>
                          {gate.passed ? '✓ Passed' : '○ Not passed'}
                        </strong>
                        <span>{gate.label}</span>
                        <small>{gate.detail}</small>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p>
                    Gate diagnostics are not available for this strategy and
                    symbol.
                  </p>
                )}
                {(trendExitRows.length > 0 || exitRows.length > 0) && (
                  <>
                    <h3>Exit gates</h3>
                    {gatePosition.exitReason === 'profit-protection' && (
                      <p>
                        Profit protection follows net return after it reaches
                        its activation level. It exits when return gives back
                        the configured amount from its peak, while preserving
                        the minimum locked profit. Volatility or a strategy
                        signal reversal did not trigger this rule.
                      </p>
                    )}
                    <ul>
                      {[...trendExitRows, ...exitRows].map((gate) => (
                        <li key={gate.label}>
                          <strong
                            className={
                              gate.status.startsWith('Triggered')
                                ? 'is-triggered'
                                : gate.status === 'Armed'
                                  ? 'is-armed'
                                  : 'is-pending'
                            }
                          >
                            {gate.status}
                          </strong>
                          <span>{gate.label}</span>
                          <small>{gate.detail}</small>
                        </li>
                      ))}
                    </ul>
                  </>
                )}
              </section>
            </div>
          );
        })()}
    </section>
  );
}
export const AutoTraderOutcomes = memo(AutoTraderOutcomesComponent);
