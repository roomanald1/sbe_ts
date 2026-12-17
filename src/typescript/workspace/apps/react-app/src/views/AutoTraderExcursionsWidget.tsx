import { useEffect, useMemo } from 'react';
import {
  CompactTable,
  OperatorMetricStrip,
  OperatorTabBar,
  useBehaviorSnapshot,
} from '@workspace/ui-platform';
import {
  AutoTraderExcursionsModel,
  EXCURSION_EVIDENCE_NOTICE,
  excursionPanelStatus,
  type ExcursionRange,
  type ExcursionSource,
  type ExcursionView,
  type AutoTraderExcursionsState,
} from '../models/AutoTraderExcursionsModel';
import {
  AutoTraderOutcomesModel,
  type AutoTraderOutcome,
} from '../models/AutoTraderOutcomesModel';
import { TradeCandleInspector } from './TradeCandleInspector';

const outcomes = new AutoTraderOutcomesModel();
const tabs: { id: ExcursionView; label: string }[] = [
  { id: 'overview', label: 'Overview' },
  { id: 'continuation', label: 'Continuation' },
  { id: 'transitions', label: 'Transitions' },
  { id: 'sensitivity', label: 'Sensitivity' },
];
export function AutoTraderExcursionsWidget() {
  const model = useMemo(() => new AutoTraderExcursionsModel(outcomes), []);
  const state = useBehaviorSnapshot(model.state$);
  useEffect(() => {
    model.start();
    return () => model.stop();
  }, [model]);
  return <AutoTraderExcursionsPanel model={model} state={state} />;
}

export function AutoTraderExcursionsPanel({
  model,
  state,
}: {
  model: AutoTraderExcursionsModel;
  state: AutoTraderExcursionsState;
}) {
  const selected = state.trades.find(
    (trade) => trade.id === state.selectedTradeId,
  );
  const panelStatus = excursionPanelStatus(
    state.view,
    state.sourceCount,
    state.completeExcursionCount,
    state.trades.filter((trade) => trade.postExitAvailable).length,
  );
  const format = (value?: number, suffix = '') =>
    typeof value === 'number' && Number.isFinite(value)
      ? `${value.toFixed(3)}${suffix}`
      : 'Unavailable';
  const quote = (value?: number) =>
    typeof value === 'number' && Number.isFinite(value)
      ? value.toLocaleString(undefined, { maximumFractionDigits: 8 })
      : 'Unavailable';
  const riskLabel = (row: (typeof state.trades)[number]) =>
    row.initialRiskEligible
      ? `${format(row.trade.initialRiskEvidence?.quoteAmount)} ${row.trade.initialRiskEvidence?.quoteCurrency ?? ''} · R eligible`
      : 'Unavailable · R ineligible';
  return (
    <section className="operator-panel auto-trader-excursions">
      <div className="operator-panel__body">
        <div className="execution-quality-toolbar">
          <span>AutoTrader / Scouts</span>
          <select
            aria-label="Source"
            value={state.source}
            onChange={(e) => model.setSource(e.target.value as ExcursionSource)}
          >
            <option value="all">All sources</option>
            <option value="autotrader">AutoTrader</option>
            <option value="scouts">Scouts</option>
          </select>
          <select
            aria-label="Date range"
            value={state.range}
            onChange={(e) => model.setRange(e.target.value as ExcursionRange)}
          >
            <option value="30d">Last 30 days</option>
            <option value="90d">Last 90 days</option>
            <option value="all">All time</option>
          </select>
          <select
            aria-label="Strategy"
            value={state.strategy}
            onChange={(e) => model.setStrategy(e.target.value)}
          >
            <option value="all">All strategies</option>
            {state.strategyOptions.map((strategy) => (
              <option key={strategy} value={strategy}>
                {strategy}
              </option>
            ))}
          </select>
          <span>
            {state.completeExcursionCount} complete excursion summaries /{' '}
            {state.sourceCount} records
          </span>
        </div>
        <OperatorTabBar
          tabs={tabs}
          selectedId={state.view}
          onSelect={(id) => model.setView(id as ExcursionView)}
          label="Excursion analysis views"
        />
        <p className="muted" role="note">
          {EXCURSION_EVIDENCE_NOTICE}
        </p>
        <OperatorMetricStrip
          label="Executable excursion evidence"
          metrics={[
            {
              label: 'Records',
              value: state.sourceCount.toLocaleString(),
              detail: state.loading
                ? 'Loading'
                : (state.error ?? 'Selected cohort'),
            },
            {
              label: 'Complete excursion summaries',
              value: state.completeExcursionCount.toLocaleString(),
              detail: 'Authoritative event coverage',
            },
            {
              label: 'Incomplete excursion summaries',
              value: state.incompleteExcursionCount.toLocaleString(),
              detail: 'Reported as incomplete; metrics are not suppressed',
              tone: 'warning',
            },
          ]}
        />
        {panelStatus && (
          <p className="muted" role="status">
            {panelStatus}
          </p>
        )}
        {state.view === 'overview' && (
          <>
            <CompactTable label="Excursion trade overview">
              <thead>
                <tr>
                  <th>Trade</th>
                  <th>Excursion evidence</th>
                  <th>Threshold crossings</th>
                  <th>Gross MFE</th>
                  <th>Gross MAE</th>
                  <th>Net P&amp;L</th>
                  <th>Initial risk / R</th>
                  <th>Post-exit</th>
                  <th>Profile</th>
                </tr>
              </thead>
              <tbody>
                {state.trades.map((row) => (
                  <tr
                    key={row.id}
                    data-selected={state.selectedTradeId === row.id}
                  >
                    <td>
                      <button
                        type="button"
                        className="auto-trader-excursions__trade-select"
                        aria-label={`Inspect ${row.trade.symbol ?? row.id} exit evidence`}
                        aria-pressed={state.selectedTradeId === row.id}
                        onClick={() => model.selectTrade(row.id)}
                      >
                        {row.trade.symbol ?? row.id}
                      </button>
                    </td>
                    <td>
                      {row.excursionEvidenceComplete
                        ? 'Complete'
                        : 'Incomplete / unavailable'}
                    </td>
                    <td>
                      {row.thresholdCrossings.length
                        ? `${row.thresholdCrossings.length} observed · fee basis unverified`
                        : (row.thresholdCrossingEvidenceStatus ??
                          'Unavailable')}
                    </td>
                    <td>{format(row.grossMfePercent, '%')}</td>
                    <td>{format(row.grossMaePercent, '%')}</td>
                    <td>{format(row.trade.netPnlUsd, ' USD')}</td>
                    <td>{riskLabel(row)}</td>
                    <td>
                      {row.postExitAvailable ? 'Observed' : 'Unavailable'}
                    </td>
                    <td>
                      {row.profileProvenanceAvailable
                        ? `${row.trade.exitProfileId} v${row.trade.exitProfileVersion}`
                        : 'Unavailable'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </CompactTable>
            {selected && (
              <div
                className="operator-panel"
                role="region"
                aria-label="Exit and protection evidence"
              >
                <strong>
                  {selected.trade.symbol ?? selected.id} · exit and protection
                  timeline
                </strong>
                <p>{selected.timelineLabel}</p>
                <p>
                  Profile: {selected.trade.exitProfileId ?? 'Unavailable'} ·
                  version: {selected.trade.exitProfileVersion ?? 'Unavailable'}{' '}
                  · as of:{' '}
                  {selected.trade.exitPolicyAsOfMs
                    ? new Date(selected.trade.exitPolicyAsOfMs).toLocaleString()
                    : 'Unavailable'}
                </p>
                <p>
                  Active stop loss: {selected.stopLossLabel} · active take
                  profit: {selected.takeProfitLabel} · exit reason:{' '}
                  {selected.exitReasonLabel}
                </p>
                <p>
                  Gross excursion: {format(selected.grossMfePercent, '%')} MFE /{' '}
                  {format(selected.grossMaePercent, '%')} MAE ·{' '}
                  {selected.excursionEvidenceComplete
                    ? 'complete'
                    : 'incomplete source evidence'}
                </p>
                <h4>Chronological threshold crossings</h4>
                {selected.thresholdCrossings.length ? (
                  <>
                    <CompactTable label="Chronological threshold crossings">
                      <thead>
                        <tr>
                          <th>Timestamp</th>
                          <th>Threshold</th>
                          <th>Source</th>
                          <th>Quote side / close mark</th>
                          <th>Observed return</th>
                          <th>Quote identity</th>
                          <th>Evidence status</th>
                        </tr>
                      </thead>
                      <tbody>
                        {selected.thresholdCrossings.map((crossing, index) => (
                          <tr
                            key={`${crossing.timestampMs}:${crossing.thresholdType}:${index}`}
                          >
                            <td>
                              {new Date(crossing.timestampMs).toLocaleString()}
                            </td>
                            <td>
                              {crossing.thresholdType} ·{' '}
                              {format(crossing.thresholdPercent, '%')} ·{' '}
                              {crossing.thresholdComparator ?? 'Unavailable'}
                            </td>
                            <td>{crossing.thresholdSource ?? 'Unavailable'}</td>
                            <td>
                              {crossing.quoteSide ?? 'Unavailable'} ·{' '}
                              {quote(crossing.closeMark)}
                            </td>
                            <td>
                              {format(crossing.observedNetReturnPercent, '%')}
                            </td>
                            <td>
                              {crossing.quoteSourceSystem ?? 'Unavailable'} ·{' '}
                              {crossing.quoteSourceEpoch ?? 'Unavailable'} ·{' '}
                              {crossing.quoteSourceCursor ?? 'Unavailable'} ·{' '}
                              {crossing.quoteSourceRecordId ?? 'Unavailable'}
                            </td>
                            <td>
                              {crossing.crossingEvidenceStatus ?? 'Unavailable'}
                              {' · '}
                              {crossing.feeRateAttribution ??
                                'Fee basis unavailable'}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </CompactTable>
                    <p className="muted">
                      Threshold touches with unverified fee schedules remain
                      ineligible for fee-aware policy evaluation and Learning.
                    </p>
                  </>
                ) : (
                  <p>
                    {selected.thresholdCrossingEvidenceStatus ??
                      'No source-backed threshold crossing evidence is available.'}
                  </p>
                )}
              </div>
            )}
          </>
        )}
        {state.view === 'continuation' && (
          <CompactTable label="Post-exit continuation observations">
            <thead>
              <tr>
                <th>Trade</th>
                <th>Observed at</th>
                <th>Horizon</th>
                <th>Best return</th>
                <th>Worst return</th>
                <th>Missed return</th>
              </tr>
            </thead>
            <tbody>
              {state.trades
                .filter((row) => row.postExitAvailable)
                .map((row) => (
                  <tr key={row.id}>
                    <td>{row.trade.symbol ?? row.id}</td>
                    <td>
                      {row.trade.postExitObservedAt
                        ? new Date(
                            row.trade.postExitObservedAt,
                          ).toLocaleString()
                        : 'Unavailable'}
                    </td>
                    <td>{format(row.trade.postExitHorizonMs, ' ms')}</td>
                    <td>{format(row.trade.postExitBestReturnPercent, '%')}</td>
                    <td>{format(row.trade.postExitWorstReturnPercent, '%')}</td>
                    <td>
                      {format(row.trade.postExitMissedReturnPercent, '%')}
                    </td>
                  </tr>
                ))}
            </tbody>
          </CompactTable>
        )}
        {state.view === 'transitions' && (
          <div className="operator-panel">
            <strong>Outcome transitions</strong>
            <p className="muted">
              Unavailable: original-cohort winner/loser/breakeven transitions
              and complete observation-window denominators are not present in
              the source contract.
            </p>
          </div>
        )}
        {state.view === 'sensitivity' && (
          <div className="operator-panel">
            <strong>Policy sensitivity</strong>
            <p className="muted">
              Unavailable: no deterministic policy comparison results or
              comparable eligible-cohort metrics are provided.
            </p>
          </div>
        )}
        {state.view === 'overview' && selected && (
          <TradeCandleInspector
            outcome={{
              ...selected.trade,
              originalMfePercent: selected.grossMfePercent,
              originalMaePercent: selected.grossMaePercent,
              originalMfeAtMs:
                selected.trade.lifetimeExcursionEvidence?.grossMfeAtMs,
              originalMaeAtMs:
                selected.trade.lifetimeExcursionEvidence?.grossMaeAtMs,
              extendedMfePercent: selected.trade.extendedGrossMfePercent,
              extendedMaePercent: selected.trade.extendedGrossMaePercent,
              extendedMfeAtMs: selected.trade.extendedMfeAtMs,
              extendedMaeAtMs: selected.trade.extendedMaeAtMs,
              originalMfePrice: excursionPrice(
                selected.trade,
                selected.grossMfePercent,
              ),
              originalMaePrice: excursionPrice(
                selected.trade,
                selected.grossMaePercent,
              ),
              extendedMfePrice: excursionPrice(
                selected.trade,
                selected.trade.extendedGrossMfePercent,
              ),
              extendedMaePrice: excursionPrice(
                selected.trade,
                selected.trade.extendedGrossMaePercent,
              ),
            }}
            initialView="combined"
            sourceLabel={
              selected.trade.scout ? 'Scout outcome' : 'Trade excursion'
            }
          />
        )}
        {state.error && <div role="status">Source error: {state.error}</div>}
        <p className="muted">
          Incomplete or restart-interrupted observations remain visible and are
          not treated as terminal outcomes. Excursion values are sourced from
          actual-trade event evidence; exchange candles are market context only.
        </p>
      </div>
    </section>
  );
}

function excursionPrice(
  trade: AutoTraderOutcome,
  percent?: number | null,
): number | undefined {
  if (
    typeof percent !== 'number' ||
    !Number.isFinite(percent) ||
    typeof trade.entryPrice !== 'number' ||
    !Number.isFinite(trade.entryPrice)
  )
    return undefined;
  const direction =
    trade.side === 'buy' ? 1 : trade.side === 'sell' ? -1 : undefined;
  return direction === undefined
    ? undefined
    : trade.entryPrice * (1 + (percent / 100) * direction);
}
