import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  applyInstanceTodayPnl,
  activitySnapshotStaleMessage,
  AutoTraderOutcomesModel,
  chunkEntryAuditDecisionIds,
  mergeLatestStrategyDecisions,
  operationalPositionForTrade,
  operationalPositionForTradeFromSnapshots,
  retryIncompleteOperationalMarkSnapshot,
  projectExecutableThresholdCrossings,
  parseLearningSummary,
  projectInitialRiskEvidence,
  projectOpenPathAcquisitionProgress,
  executablePathFromAudit,
  projectClosedExcursionEvidence,
  projectExtendedPathStatus,
  projectOpenPositionLifecycleIdentity,
  projectLedgerLifecycleIdentity,
  reconcileClosedOutcomeAuditFields,
  projectCurrentEffectiveThresholds,
  projectSelectedExitParameters,
  resolveLedgerOrder,
  strategyInstanceForClose,
} from './AutoTraderOutcomesModel';
import type { AutoTraderOutcome } from './AutoTraderOutcomesModel';
import type { OperationalPosition } from './AutoTraderOutcomesModel';
import { buildLegacyLedgerOutcomes } from './legacy_ledger_outcomes';
import type { PositionTrade } from './PositionTypes';

describe('AutoTraderOutcomesModel', () => {
  it('keeps targeted audit requests below the URL budget and preserves each ID once', () => {
    const ids = Array.from(
      { length: 180 },
      (_, index) =>
        `decision:${'x'.repeat(72)}:${index.toString().padStart(3, '0')}`,
    );
    const urls = chunkEntryAuditDecisionIds([...ids, ids[0]]);
    assert.ok(urls.length > 1);
    assert.ok(urls.every((url) => url.length <= 4_000));
    const recovered = urls.flatMap((url) =>
      decodeURIComponent(url.split('decision_ids=')[1]).split(','),
    );
    assert.deepEqual(recovered, ids);
  });

  it('marks stale or unversioned Closed activity snapshots as not current', () => {
    assert.equal(
      activitySnapshotStaleMessage({
        snapshot_state: 'stale',
        snapshot_age_ms: 1_007_917,
        snapshot_last_error:
          'activity snapshot refresh timed out after 10000 ms',
      }),
      'Closed activity snapshot is stale · last generated 1007s ago · activity snapshot refresh timed out after 10000 ms',
    );
    assert.equal(
      activitySnapshotStaleMessage({
        snapshot_state: 'fresh',
        snapshot_age_ms: 50,
      }),
      undefined,
    );
    assert.equal(
      activitySnapshotStaleMessage({}),
      'Closed activity snapshot freshness is unavailable',
    );
  });

  it('projects persisted gross and net excursion values without calculating missing values', () => {
    const path = executablePathFromAudit({
      price_path_evidence: {
        complete: true,
        gross_executable_mfe_percent: 1.25,
        gross_executable_mae_percent: -0.75,
        net_executable_mfe_percent: null,
        net_executable_mae_percent: null,
        fee_adjusted_mfe_mae_status:
          'not_computed_without_path_level_execution_costs',
      },
    });
    assert.equal(path?.grossExecutableMfePercent, 1.25);
    assert.equal(path?.grossExecutableMaePercent, -0.75);
    assert.equal(path?.netExecutableMfePercent, undefined);
    assert.equal(path?.netExecutableMaePercent, undefined);
    assert.equal(
      path?.feeAdjustedMfeMaeStatus,
      'not_computed_without_path_level_execution_costs',
    );
  });

  it('uses only explicit extended-path lifecycle state and exposes missing coverage', () => {
    assert.deepEqual(
      projectExtendedPathStatus({
        coverage_status: 'interrupted',
        missing_reasons: ['extended_path_gap'],
      }),
      { status: 'interrupted', missingReasons: ['extended_path_gap'] },
    );
    assert.deepEqual(projectExtendedPathStatus(undefined), {
      status: 'unavailable',
      missingReasons: [
        'post_exit_observation_not_present_in_activity_response',
      ],
    });
    assert.equal(
      projectExtendedPathStatus({ coverage_status: 'collecting' }).status,
      'collecting',
    );
  });

  it('prefers canonical closed-trade excursion summaries and maps extended state', () => {
    const row = {
      rowId: 'ledger-summary:trade-1',
      status: 'Closed',
      grossMfePercent: 2.5,
      grossMaePercent: -1.25,
      lifetimeExcursionEvidence: {
        gross_mfe_percent: 2.5,
        gross_mae_percent: -1.25,
        net_mfe_percent: null,
        net_mae_percent: null,
        net_excursion_status:
          'unavailable_until_sample_size_and_partial_fill_costs_are_attributed',
        complete: true,
        event_sample_count: 40,
        event_maximum_gap_ms: 800,
        gross_mfe_at_ms: 1_200,
        gross_mae_at_ms: 1_300,
        event_metrics_complete: true,
        missing_reasons: [],
      },
      extendedObservation: {
        status: 'collecting',
        sampleCount: 7,
        complete: false,
        missingReasons: ['post_exit_observation_pending'],
      },
    } as unknown as Parameters<typeof projectClosedExcursionEvidence>[0];
    const projected = projectClosedExcursionEvidence(row, {
      net_return_percent: 0.42,
      realized_r_evidence: { net_realized_r_multiple: 0.8 },
      independent_reconciliation: {
        status: 'reconciled',
        source: 'paper_exchange_receipt',
      },
      price_path_evidence: {
        gross_executable_mfe_percent: 9.9,
        gross_executable_mae_percent: -8.8,
      },
    });
    assert.equal(
      projected.executablePricePathEvidence?.source,
      'persisted_canonical_summary',
    );
    assert.equal(
      projected.executablePricePathEvidence?.grossExecutableMfePercent,
      2.5,
    );
    assert.equal(
      projected.executablePricePathEvidence?.grossExecutableMaePercent,
      -1.25,
    );
    assert.equal(
      projected.executablePricePathEvidence?.netExecutableMfePercent,
      undefined,
    );
    assert.equal(
      projected.executablePricePathEvidence?.feeAdjustedMfeMaeStatus,
      'unavailable_until_sample_size_and_partial_fill_costs_are_attributed',
    );
    assert.equal(projected.lifetimeExcursionEvidence?.sampleCount, 40);
    assert.equal(projected.realizedNetReturnPercent, 0.42);
    assert.equal(projected.realizedRMultiple, 0.8);
    assert.deepEqual(projected.independentReconciliation, {
      status: 'reconciled',
      source: 'paper_exchange_receipt',
    });
    assert.equal(projected.lifetimeExcursionEvidence?.grossMfeAtMs, 1_200);
    assert.equal(projected.extendedPathStatus, 'collecting');
    assert.deepEqual(projected.extendedPathMissingReasons, [
      'post_exit_observation_pending',
    ]);
  });

  it('labels audit excursion fallback only when canonical summary is absent', () => {
    const row = {
      rowId: 'ledger-summary:legacy-trade',
      status: 'Closed',
    } as Parameters<typeof projectClosedExcursionEvidence>[0];
    const projected = projectClosedExcursionEvidence(row, {
      price_path_evidence: {
        gross_executable_mfe_percent: 0.7,
        gross_executable_mae_percent: -0.4,
        fee_adjusted_mfe_mae_status:
          'not_computed_without_path_level_execution_costs',
      },
    });
    assert.equal(
      projected.executablePricePathEvidence?.source,
      'exit_audit_fallback',
    );
    assert.equal(
      projected.executablePricePathEvidence?.sourceStatus,
      'canonical_lifetime_summary_unavailable',
    );
    assert.equal(
      projected.executablePricePathEvidence?.grossExecutableMfePercent,
      0.7,
    );
    assert.equal(
      projected.executablePricePathEvidence?.netExecutableMaePercent,
      undefined,
    );
  });

  it('projects source-backed threshold crossing provenance without fee validation claims', () => {
    const crossings = projectExecutableThresholdCrossings([
      {
        threshold_type: 'take_profit',
        timestamp_ms: 2_000,
        observed_net_return_percent: 1.2,
        quote_source_record_id: 'quote-2',
        fee_rate_attribution:
          'local_estimate_unverified_against_effective_paper_exchange_schedule',
      },
      {
        threshold_type: 'stop_loss',
        timestamp_ms: 1_000,
        quote_side: 'bid',
        close_mark: 99.5,
      },
      { threshold_type: 'invalid_without_timestamp' },
    ]);
    assert.equal(crossings.length, 2);
    assert.equal(crossings[0].timestampMs, 2_000);
    assert.equal(
      crossings[0].feeRateAttribution,
      'local_estimate_unverified_against_effective_paper_exchange_schedule',
    );
    assert.equal(crossings[1].closeMark, 99.5);
  });

  it('joins operational valuation only by one exact canonical trade identity', () => {
    const exact = {
      symbol: 'BTC-USDT',
      quantity: 0.5,
      average_entry_price: 100,
      realized_pnl: 0,
      entry_fees: 0.01,
      fees_paid: 0.01,
      estimated_exit_fee_rate: 0.001,
      last_trade_timestamp: 10,
      canonical_trade_ids: ['trade-1'],
      net_unrealized_usd: 0.2,
    } as OperationalPosition;
    assert.equal(operationalPositionForTrade([exact], 'trade-1'), exact);
    assert.equal(operationalPositionForTrade([exact], 'trade-2'), undefined);
    assert.equal(operationalPositionForTrade([exact], undefined), undefined);
    assert.equal(operationalPositionForTrade([exact], 'trade-1', 2), undefined);
    assert.equal(
      operationalPositionForTrade(
        [exact, { ...exact, net_unrealized_usd: 0.3 }],
        'trade-1',
      ),
      undefined,
    );
    assert.equal(
      operationalPositionForTrade(
        [{ ...exact, canonical_trade_ids: ['trade-1', 'trade-2'] }],
        'trade-1',
      ),
      undefined,
    );
    const tradeScoped = {
      ...exact,
      trade_id: 'trade-1',
      canonical_trade_ids: ['trade-1'],
      quantity: 0.25,
      net_unrealized_usd: 0.05,
    };
    assert.equal(
      operationalPositionForTrade([tradeScoped], tradeScoped.trade_id, 1),
      tradeScoped,
    );
  });

  it('falls back from missing trade-scoped rows only to an exact unambiguous aggregate trade', () => {
    const scopedOtherTrade = {
      symbol: 'ETH-USDT',
      trade_id: 'trade-other',
      quantity: 0.2,
      average_entry_price: 100,
      realized_pnl: 0,
      entry_fees: 0,
      fees_paid: 0,
      estimated_exit_fee_rate: 0,
      last_trade_timestamp: 10,
      canonical_trade_ids: ['trade-other'],
    } as OperationalPosition;
    const exactAggregate = {
      ...scopedOtherTrade,
      quantity: 0.5,
      canonical_trade_ids: ['trade-target'],
      executable_mark: 101,
    } as OperationalPosition;
    const scopedWithoutMark = {
      ...exactAggregate,
      trade_id: 'trade-target',
      executable_mark: null,
    } as OperationalPosition;

    assert.equal(
      operationalPositionForTradeFromSnapshots(
        [scopedOtherTrade],
        [exactAggregate],
        'trade-target',
      ),
      exactAggregate,
    );
    assert.equal(
      operationalPositionForTradeFromSnapshots(
        [scopedWithoutMark],
        [exactAggregate],
        'trade-target',
      ),
      exactAggregate,
    );
    assert.equal(
      operationalPositionForTradeFromSnapshots(
        [scopedOtherTrade],
        [
          {
            ...exactAggregate,
            canonical_trade_ids: ['trade-target', 'trade-other'],
          },
        ],
        'trade-target',
      ),
      undefined,
    );
  });

  it('uses the exact short trade break-even instead of a symbol aggregate', () => {
    const shortTrade = {
      symbol: 'TRX-USDT',
      trade_id: 'trade-short',
      quantity: -1.5435,
      average_entry_price: 0.448,
      realized_pnl: 0,
      entry_fees: -0.0007,
      fees_paid: -0.0007,
      estimated_exit_fee_rate: 0.001,
      last_trade_timestamp: 10,
      canonical_trade_ids: ['trade-short'],
      breakeven_price: 0.4485,
      executable_mark: 0.4475,
    } as OperationalPosition;
    const symbolAggregate = {
      ...shortTrade,
      trade_id: null,
      quantity: -3.087,
      canonical_trade_ids: ['trade-short', 'trade-other'],
      breakeven_price: 0.289718,
    } as OperationalPosition;

    assert.equal(
      operationalPositionForTradeFromSnapshots(
        [shortTrade],
        [symbolAggregate],
        'trade-short',
      ),
      shortTrade,
    );
  });

  it('retries one incomplete PM mark snapshot and selects the recovered fresh mark', async () => {
    const incomplete = {
      schema_version: 1,
      captured_at_ms: 1_000,
      positions: [
        {
          symbol: 'LINK-USDT',
          quantity: -0.25,
          executable_mark: null,
        } as OperationalPosition,
      ],
    };
    const recovered = {
      schema_version: 1,
      captured_at_ms: 2_100,
      positions: [
        {
          ...incomplete.positions[0],
          executable_mark: 9.29,
          valuation_status: 'complete',
        },
      ],
    };
    const snapshots = [incomplete, recovered];
    let calls = 0;
    let waitedMs = 0;

    const selected = await retryIncompleteOperationalMarkSnapshot(
      async () => snapshots[calls++],
      async (milliseconds) => {
        waitedMs = milliseconds;
      },
    );

    assert.equal(calls, 2);
    assert.equal(waitedMs, 1_100);
    assert.equal(selected, recovered);
  });

  it('uses selected thresholds and source from the explicit position contract', () => {
    assert.deepEqual(
      projectSelectedExitParameters(
        {
          selected_stop_loss_percent: 0.42,
          selected_take_profit_percent: 0.9,
          stop_loss_source: 'validated_exit_policy',
          take_profit_source: 'strategy_default_profile',
        },
        {
          effective_stop_loss_percent: 0.5,
          effective_take_profit_percent: 0.8,
        },
      ),
      {
        selectedStopLossPercent: 0.42,
        selectedTakeProfitPercent: 0.9,
        selectedStopLossSource: 'validated_exit_policy',
        selectedTakeProfitSource: 'strategy_default_profile',
        selectedStopLossEvidenceSource:
          'activity.strategy_positions.selected_stop_loss_percent',
        selectedTakeProfitEvidenceSource:
          'activity.strategy_positions.selected_take_profit_percent',
      },
    );
  });

  it('does not project fallback or compatibility thresholds as effective for signal-managed exits', () => {
    assert.deepEqual(
      projectCurrentEffectiveThresholds(
        {
          exit_control_mode: 'signal_managed',
          stop_loss_percent: null,
          take_profit_percent: null,
          effective_stop_loss_percent: 0.5,
          effective_take_profit_percent: 0.75,
        },
        { stop_loss_percent: 0.5, take_profit_percent: 0.75 },
      ),
      {
        currentEffectiveStopLossPercent: undefined,
        currentEffectiveTakeProfitPercent: undefined,
      },
    );
    assert.deepEqual(
      projectCurrentEffectiveThresholds({
        exit_control_mode: 'threshold_managed',
        stop_loss_percent: 0.4,
        take_profit_percent: 0.8,
      }),
      {
        currentEffectiveStopLossPercent: 0.4,
        currentEffectiveTakeProfitPercent: 0.8,
      },
    );
  });

  it('does not project a fallback take-profit when the position marks TP inactive', () => {
    assert.deepEqual(
      projectCurrentEffectiveThresholds(
        {
          exit_control_mode: 'protective_stop_only',
          take_profit_active: false,
          stop_loss_percent: 0.5,
          take_profit_percent: null,
          effective_stop_loss_percent: 0.5,
          effective_take_profit_percent: null,
        },
        { stop_loss_percent: 0.5, take_profit_percent: 0.75 },
      ),
      {
        currentEffectiveStopLossPercent: 0.5,
        currentEffectiveTakeProfitPercent: undefined,
      },
    );
  });

  it('uses entry audit values only as selected-threshold values with audit provenance', () => {
    assert.deepEqual(
      projectSelectedExitParameters(
        {},
        {
          effective_stop_loss_percent: 0.5,
          effective_take_profit_percent: 0.8,
        },
      ),
      {
        selectedStopLossPercent: 0.5,
        selectedTakeProfitPercent: 0.8,
        selectedStopLossSource: undefined,
        selectedTakeProfitSource: undefined,
        selectedStopLossEvidenceSource:
          'entry audit effective_stop_loss_percent',
        selectedTakeProfitEvidenceSource:
          'entry audit effective_take_profit_percent',
      },
    );
  });

  it('requires explicit eligibility and complete fill-linked evidence for initial risk', () => {
    const reference = {
      schema_version: 1,
      quote_currency: 'USDT',
      stop_loss_percent: 0.5,
      quote_amount: 4.25,
      fill_ids: ['pm-fill:v1:epoch:1'],
      status: 'complete',
    };
    assert.deepEqual(
      projectInitialRiskEvidence(reference, 'eligible_for_r_multiple'),
      {
        eligibilityStatus: 'eligible_for_r_multiple',
        referenceStatus: 'complete',
        eligibleForRMultiple: true,
        quoteCurrency: 'USDT',
        quoteAmount: 4.25,
        stopLossPercent: 0.5,
        fillIdCount: 1,
        source: 'activity.initial_risk_reference',
      },
    );
    const incomplete = projectInitialRiskEvidence(
      { ...reference, status: 'incomplete' },
      'eligible_for_r_multiple',
    );
    assert.equal(incomplete.eligibleForRMultiple, false);
    assert.equal(incomplete.quoteAmount, undefined);
    const missingEligibility = projectInitialRiskEvidence(reference, undefined);
    assert.equal(missingEligibility.eligibleForRMultiple, false);
    assert.equal(missingEligibility.quoteAmount, undefined);
  });

  it('projects explicit canonical identity onto open positions without inference', () => {
    const row = {
      rowId: 'open:DOGE-USDT:live-vwap-dislocation',
      status: 'Open',
      decisionId: 'decision-open',
      symbol: 'DOGE-USDT',
      side: 'sell',
      openedAt: 200,
      quantity: 2,
      signedQuantity: -2,
      entryPrice: 0.05,
      pnl: 0,
      entryFees: -0.001,
      estimatedExitFeeRate: 0.0008,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'live-vwap-dislocation',
      direction: 'bearish',
      strength: null,
      scout: false,
      source: 'exploratory',
      components: {},
    } as AutoTraderOutcome;
    const projected = projectOpenPositionLifecycleIdentity(row, {
      trade_id: 'trade-1',
      opportunity_id: 'opportunity-1',
      episode_id: 'episode-1',
      profile_id: 'profile-1',
      profile_hash: 'sha256:v1:profile',
      profile_version: 3,
      execution_mode: 'paper',
      entry_policy: 'exploratory',
      source: 'auto_trader_entry_reservation',
    });
    assert.equal(projected.tradeId, 'trade-1');
    assert.equal(projected.opportunityId, 'opportunity-1');
    assert.equal(projected.episodeId, 'episode-1');
    assert.equal(projected.entryProfileId, 'profile-1');
    assert.equal(projected.entryProfileHash, 'sha256:v1:profile');
    assert.equal(projected.entryProfileVersion, 3);
    assert.equal(projected.executionMode, 'paper');
    assert.equal(projected.entryPolicy, 'exploratory');
    assert.equal(projected.lifecycleSource, 'auto_trader_entry_reservation');
    assert.equal(projectOpenPositionLifecycleIdentity(row, undefined), row);
  });

  it('projects open durable-path acquisition metadata without granting completeness', () => {
    const progress = projectOpenPathAcquisitionProgress({
      coverage_status: 'incomplete',
      history_complete: false,
      total_sample_count: 4_285,
      acquisition_classification: 'ongoing_live_acquisition',
      storage_identity_status: 'exact_entry_decision_alias',
      storage_trade_id: 'decision-btc-open',
      durable_read_at_ms: 1_800_000_000_000,
      missing_reasons: ['lifetime_event_summary_not_persisted'],
      replay_eligibility: {
        status: 'incomplete',
        reason: 'durable_path_incomplete',
      },
      lifetime_excursion_evidence: {
        gross_mfe_percent: null,
        gross_mae_percent: null,
        event_sample_count: 0,
        complete: false,
      },
    });

    assert.deepEqual(progress, {
      coverageStatus: 'incomplete',
      historyComplete: false,
      totalSampleCount: 4_285,
      acquisitionClassification: 'ongoing_live_acquisition',
      storageIdentityStatus: 'exact_entry_decision_alias',
      storageTradeId: 'decision-btc-open',
      durableReadAtMs: 1_800_000_000_000,
      missingReasons: ['lifetime_event_summary_not_persisted'],
      lifetimeEventSampleCount: 0,
      lifetimeEventMaximumGapMs: undefined,
      lifetimeEventComplete: false,
      lifetimeEventMfePercent: undefined,
      lifetimeEventMaePercent: undefined,
      replayEligibilityStatus: 'incomplete',
      replayEligibilityReason: 'durable_path_incomplete',
    });
  });

  it('projects only explicit ledger lifecycle IDs onto the outcome row', () => {
    const legacy = {
      rowId: 'ledger-trade:legacy-fill',
      status: 'Closed' as const,
      decisionId: 'decision-legacy',
      symbol: 'BTC-USDT',
      side: 'buy',
      openedAt: 10,
      quantity: 1,
      signedQuantity: 1,
      entryPrice: 100,
      pnl: 2,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'unattributed',
      direction: '—',
      strength: null,
      scout: false,
      source: 'unknown' as const,
      components: {},
      ledgerTrade: {
        id: 'ledger-fill-id',
        symbol: 'BTC-USDT',
        side: 'buy' as const,
        quantity: 1,
        execution_price: 100,
        timestamp: 10,
      },
    };
    assert.equal(projectLedgerLifecycleIdentity(legacy), legacy);

    const linked = {
      ...legacy,
      ledgerTrade: {
        ...legacy.ledgerTrade,
        lifecycle: {
          opportunity_id: 'opp-7',
          episode_id: 'episode-3',
          trade_id: 'trade-9',
        },
      },
    } as unknown as AutoTraderOutcome;
    const projected = projectLedgerLifecycleIdentity(linked);
    assert.equal(projected.opportunityId, 'opp-7');
    assert.equal(projected.episodeId, 'episode-3');
    assert.equal(projected.tradeId, 'trade-9');
    assert.equal(projected.rowId, legacy.rowId);
    assert.equal(projected.pnl, legacy.pnl);

    const summary = {
      ...legacy,
      rowId: 'ledger-summary:decision-legacy:BTC-USDT',
      provenance: {
        opportunityId: 'opp-summary',
        episodeId: 'episode-summary',
        tradeId: 'trade-summary',
        profileId: 'profile-v7',
        profileHash: 'sha256:v1:profile',
        profileVersion: 7,
        executionMode: 'paper',
        entryPolicy: 'exploratory',
        source: 'auto_trader_entry_reservation',
      },
    } as AutoTraderOutcome;
    const projectedSummary = projectLedgerLifecycleIdentity(summary);
    assert.equal(projectedSummary.tradeId, 'trade-summary');
    assert.equal(projectedSummary.opportunityId, 'opp-summary');
    assert.equal(projectedSummary.episodeId, 'episode-summary');
    assert.equal(projectedSummary.entryProfileId, 'profile-v7');
    assert.equal(projectedSummary.entryProfileHash, 'sha256:v1:profile');
    assert.equal(projectedSummary.entryProfileVersion, 7);
    assert.equal(projectedSummary.executionMode, 'paper');
    assert.equal(projectedSummary.entryPolicy, 'exploratory');
    assert.equal(
      projectedSummary.lifecycleSource,
      'auto_trader_entry_reservation',
    );
  });

  it('fills placeholder closed-row attribution from exact decision audits', () => {
    const incomplete = {
      rowId: 'ledger-summary:decision-closed',
      status: 'Closed',
      decisionId: 'decision-closed',
      symbol: 'BTC-USDT',
      side: '—',
      openedAt: 1_000,
      quantity: 1,
      signedQuantity: 1,
      entryPrice: 100,
      pnl: 1,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'unattributed',
      direction: '—',
      strength: null,
      scout: false,
      source: 'unknown',
      components: {},
    } as AutoTraderOutcome;
    const reconciled = reconcileClosedOutcomeAuditFields(
      incomplete,
      {
        decision_id: 'decision-closed',
        stage: 'entry',
        side: 'buy',
        direction: 'bullish',
        strategy: 'mean-reversion',
      },
      { decision_id: 'decision-closed', stage: 'exit', reason: 'take-profit' },
    );
    assert.equal(reconciled.side, 'buy');
    assert.equal(reconciled.direction, 'bullish');
    assert.equal(reconciled.strategy, 'mean-reversion');
    assert.equal(reconciled.exitReason, 'take-profit');
  });

  it('leaves missing lifecycle links absent without deriving historical IDs', () => {
    const row = {
      rowId: 'ledger-trade:old-fill',
      status: 'Closed' as const,
      decisionId: 'decision-old',
      symbol: 'BTC-USDT',
      side: 'buy',
      openedAt: 1_234,
      quantity: 1,
      signedQuantity: 1,
      entryPrice: 100,
      pnl: 0,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'unattributed',
      direction: '—',
      strength: null,
      scout: false,
      source: 'unknown' as const,
      components: {},
      ledgerTrade: {
        id: 'ledger-fill-id',
        symbol: 'BTC-USDT',
        side: 'buy' as const,
        quantity: 1,
        execution_price: 100,
        timestamp: 1_234,
        lifecycle: {
          opportunity_id: null,
          episode_id: '',
          trade_id: undefined,
        },
      },
    } as unknown as Parameters<typeof projectLedgerLifecycleIdentity>[0];
    const projected = projectLedgerLifecycleIdentity(row);
    assert.equal('opportunityId' in projected, false);
    assert.equal('episodeId' in projected, false);
    assert.equal('tradeId' in projected, false);
  });

  it('normalizes exact open lifecycle and closed summary structure provenance', () => {
    const structureAttribution = {
      schema_version: 'structure_attribution:v1',
      catalogue_id: 'REV-SFP',
      detector_id: 'REV-SFP:v1',
      detector_version: 'REV-SFP:v1',
      variant_id: 'default',
      parameters_sha256: `sha256:${'a'.repeat(64)}`,
      parameters: { penetration_atr: 0.1 },
      opportunity_cluster_id: 'cluster-1',
      arm_role: 'baseline',
      context: {
        timeframe: '5m',
        direction: 'bullish',
        level: 100,
        sweep_extreme: 95,
        target_level: 110,
        occurred_at_ms: 1_000,
        detected_at_ms: 1_100,
        confirmed_at_ms: 1_200,
        expiry_at_ms: 2_000,
      },
    };
    const structurePolicyReference = {
      policy_id: 'policy-1',
      policy_version: 3,
      policy_hash: `sha256:${'b'.repeat(64)}`,
      profile_id: 'profile-1',
      profile_version: 2,
    };
    const open = projectOpenPositionLifecycleIdentity(
      {
        rowId: 'open:BTC-USDT',
        status: 'Open',
        symbol: 'BTC-USDT',
      } as AutoTraderOutcome,
      {
        structure_attribution: structureAttribution,
        structure_policy_reference: structurePolicyReference,
      },
    );
    assert.equal(open.structureAttribution?.detectorId, 'REV-SFP:v1');
    assert.equal(open.structureAttribution?.context?.occurred_at_ms, 1_000);
    assert.equal(open.structurePolicyReference?.policyId, 'policy-1');
    assert.equal(open.structurePolicyReference?.profileVersion, 2);

    const closed = projectLedgerLifecycleIdentity({
      ...open,
      rowId: 'ledger-summary:trade-1',
      status: 'Closed',
      ledgerTrade: undefined,
      provenance: {
        structureAttribution,
        structurePolicyReference,
      },
    } as AutoTraderOutcome);
    assert.equal(
      closed.structureAttribution?.opportunityClusterId,
      'cluster-1',
    );
    assert.equal(
      closed.structurePolicyReference?.policyHash,
      structurePolicyReference.policy_hash,
    );

    const legacy = projectLedgerLifecycleIdentity({
      ...open,
      rowId: 'ledger-summary:legacy',
      status: 'Closed',
      ledgerTrade: undefined,
      provenance: null,
      structureAttribution: undefined,
      structurePolicyReference: undefined,
    } as AutoTraderOutcome);
    assert.equal(legacy.structureAttribution, undefined);
    assert.equal(legacy.structurePolicyReference, undefined);
  });

  it('distinguishes unavailable Learning summaries from empty recent outcomes', () => {
    assert.deepEqual(parseLearningSummary(undefined), {
      rows: [],
      status: 'unavailable',
    });
    assert.deepEqual(parseLearningSummary({ status: 'empty', summaries: [] }), {
      rows: [],
      status: 'empty',
    });
    assert.deepEqual(
      parseLearningSummary({
        status: 'unavailable',
        summaries: [],
        reason: 'persisted_learned_profiles_field_unavailable',
      }),
      { rows: [], status: 'unavailable' },
    );
    assert.deepEqual(
      parseLearningSummary({
        status: 'available',
        summaries: [{ strategy: 'live-momentum', learning_samples: 2 }],
      }),
      {
        rows: [{ strategy: 'live-momentum', learning_samples: 2 }],
        status: 'available',
      },
    );
  });

  it('uses the newest decision audit instead of an older strategy reason', () => {
    const latest = mergeLatestStrategyDecisions(
      {
        'live-momentum': {
          timestamp: 1_000,
          symbols: ['ETH-USDT'],
          reason: 'older order reason',
        },
      },
      [
        {
          stage: 'decision',
          timestamp: 2_000,
          status: 'skipped',
          strategy: 'live-momentum',
          symbol: 'BTC-USDT',
          reason: 'entry gate rejected',
        },
        {
          stage: 'decision',
          timestamp: 3_000,
          status: 'selected',
          strategy: 'live-momentum',
          symbol: 'XRP-USDT',
          reason: 'candidate selected',
        },
        {
          stage: 'entry',
          timestamp: 4_000,
          strategy: 'live-momentum',
          symbol: 'SOL-USDT',
          reason: 'not a strategy decision',
        },
      ],
    );
    assert.deepEqual(latest['live-momentum'], {
      timestamp: 2_000,
      symbols: ['BTC-USDT'],
      reason: 'entry gate rejected',
    });
  });

  it('keeps total net P&L and exposes today P&L separately', () => {
    const row = {
      rowId: 'ledger-summary:1',
      status: 'Closed' as const,
      decisionId: 'instance-1',
      symbol: 'CC-USDT',
      side: 'sell',
      openedAt: 1,
      quantity: 2,
      signedQuantity: -2,
      entryPrice: 1,
      pnl: 2,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'live-momentum',
      direction: 'BEARISH',
      strength: null,
      scout: false,
      source: 'unknown' as const,
      components: {},
    };
    const [updated] = applyInstanceTodayPnl(
      [row],
      { 'instance-1': 4.25 },
      { USDT: 1 },
    );
    assert.equal(updated.netPnlUsd, 2);
    assert.equal(updated.todayRealizedUsd, 4.25);
  });

  it('uses the configured stablecoin parity when the UI FX snapshot omits it', () => {
    const row = {
      rowId: 'ledger-summary:stablecoin',
      status: 'Closed' as const,
      decisionId: 'stablecoin-instance',
      symbol: 'CC-USDT',
      side: 'sell',
      openedAt: 1,
      quantity: 2,
      signedQuantity: -2,
      entryPrice: 1,
      pnl: 2,
      entryFees: 0,
      totalFees: 0.25,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'live-momentum',
      direction: 'BEARISH',
      strength: null,
      scout: false,
      source: 'unknown' as const,
      components: {},
    };
    const [updated] = applyInstanceTodayPnl(
      [row],
      { 'stablecoin-instance': 1.5 },
      {},
    );
    assert.equal(updated.netPnlUsd, 2);
    assert.equal(updated.feesUsd, 0.25);
    assert.equal(updated.todayRealizedUsd, 1.5);
  });

  it('keeps per-fill net P&L when applying the instance total to closed rows', () => {
    const row = {
      rowId: 'ledger-trade:fill-1',
      status: 'Closed' as const,
      decisionId: 'instance-1',
      symbol: 'CC-USDT',
      side: 'sell',
      openedAt: 1,
      quantity: 2,
      signedQuantity: -2,
      entryPrice: 1,
      pnl: 0,
      entryFees: 0,
      estimatedExitFeeRate: 0,
      estimatedExitSlippageBps: 0,
      pnlQuoteCurrency: 'USDT',
      strategy: 'live-momentum',
      direction: 'BEARISH',
      strength: null,
      scout: false,
      source: 'unknown' as const,
      components: {},
      netPnlUsd: -0.12,
      ledgerTrade: {
        id: 'fill-1',
        symbol: 'CC-USDT',
        side: 'sell' as const,
        quantity: 2,
        execution_price: 1,
        timestamp: 1,
      },
    };
    const [updated] = applyInstanceTodayPnl(
      [row],
      { 'instance-1': -0.4 },
      { USDT: 1 },
    );
    assert.equal(updated.netPnlUsd, -0.12);
  });

  it('resolves a protective barrier fill to its strategy entry instance', () => {
    const stop = {
      timestamp: 200,
      symbol: 'PEPE-USDT',
      side: 'buy',
      execution_order_id: 'barrier-200-1',
      purpose: 'stop-loss',
      strategy: 'live-vwap-dislocation',
      filled_quantity: 1,
    };
    const entry = {
      timestamp: 100,
      symbol: 'PEPE-USDT',
      side: 'sell',
      purpose: 'signal',
      strategy: 'live-vwap-dislocation',
      decision_id: 'entry-decision',
      filled_quantity: 1,
    };
    const trade: PositionTrade = {
      id: 'fill-1',
      symbol: 'PEPE-USDT',
      side: 'buy',
      quantity: 1,
      execution_price: 1,
      timestamp: 250,
      parent_order_id: 'barrier-200-1',
    };
    const resolved = resolveLedgerOrder(
      trade,
      new Map([[String(stop.timestamp), stop]]),
      [entry, stop],
    );
    assert.equal(resolved?.strategy, 'live-vwap-dislocation');
    assert.equal(resolved?.decision_id, 'entry-decision');
  });
  it('combines legacy entry and exit fills into realized position cycles', () => {
    const trades: PositionTrade[] = [
      {
        id: 'buy-win',
        symbol: 'BTC-USDT',
        side: 'buy',
        quantity: 1,
        execution_price: 100,
        timestamp: 1,
        parent_order_id: 'entry-win',
      },
      {
        id: 'sell-win',
        symbol: 'BTC-USDT',
        side: 'sell',
        quantity: 1,
        execution_price: 110,
        timestamp: 2,
        parent_order_id: 'exit-win',
      },
      {
        id: 'buy-loss',
        symbol: 'BTC-USDT',
        side: 'buy',
        quantity: 1,
        execution_price: 100,
        timestamp: 3,
        parent_order_id: 'entry-loss',
      },
      {
        id: 'sell-loss',
        symbol: 'BTC-USDT',
        side: 'sell',
        quantity: 1,
        execution_price: 90,
        timestamp: 4,
        parent_order_id: 'exit-loss',
      },
    ];
    const rows = buildLegacyLedgerOutcomes(
      'BTC-USDT',
      trades,
      'USDT',
      1,
      { 'exit-win': 10, 'exit-loss': -10 },
      { 'exit-win': 10 },
      new Map(),
    );
    const summaries = rows.filter((row) =>
      row.rowId.startsWith('ledger-summary:'),
    );
    assert.equal(summaries.length, 2);
    assert.deepEqual(
      summaries.map((row) => row.side),
      ['buy', 'buy'],
    );
    assert.deepEqual(
      summaries.map((row) => row.todayRealizedUsd),
      [10, 0],
    );
    assert.deepEqual(
      summaries.map((row) => row.netPnlUsd),
      [10, 0],
      'the closed ledger summary net uses the today-only window',
    );
    assert.equal(
      rows.filter((row) => row.rowId.startsWith('ledger-trade:')).length,
      4,
    );
  });

  it('keeps realized exit P&L when the entry fill is on an older unloaded page', () => {
    const rows = buildLegacyLedgerOutcomes(
      'BTC-USDT',
      [
        {
          id: 'exit-only',
          symbol: 'BTC-USDT',
          side: 'sell',
          quantity: 1,
          execution_price: 110,
          timestamp: 2,
          parent_order_id: 'exit',
        },
      ],
      'USDT',
      1,
      { exit: 8 },
      { exit: 8 },
      new Map(),
    );
    const summary = rows.find((row) => row.rowId.startsWith('ledger-summary:'));
    assert.equal(summary?.netPnlUsd, 8);
    assert.equal(summary?.todayRealizedUsd, 8);
  });

  it('keeps partially attributed closed fills visible without inventing P&L', () => {
    const rows = buildLegacyLedgerOutcomes(
      'BTC-USDT',
      [
        {
          id: 'unattributed-entry',
          symbol: 'BTC-USDT',
          side: 'buy',
          quantity: 1,
          execution_price: 100,
          timestamp: 1,
          parent_order_id: 'entry-order',
        },
        {
          id: 'unattributed-exit',
          symbol: 'BTC-USDT',
          side: 'sell',
          quantity: 1,
          execution_price: 110,
          timestamp: 2,
          parent_order_id: 'exit-order',
        },
      ],
      'USDT',
      1,
      {},
      {},
      new Map(),
    );
    const summary = rows.find((row) => row.rowId.startsWith('ledger-summary:'));
    assert.equal(summary?.status, 'Closed');
    assert.equal(summary?.netPnlUsd, undefined);
    assert.equal(summary?.todayRealizedUsd, undefined);
    assert.equal(
      rows.filter((row) => row.rowId.startsWith('ledger-trade:')).length,
      2,
    );
    const exit = rows.find(
      (row) => row.rowId === 'ledger-trade:unattributed-exit',
    );
    assert.equal(exit?.netPnlUsd, undefined);
    assert.equal(exit?.pnl, 0);
  });

  it('tracks close confirmation state', () => {
    const model = new AutoTraderOutcomesModel();
    assert.equal(model.state$.value.loading, true);
    model.requestClose('BTC-USDT');
    assert.equal(
      model.state$.value.confirmingCloseSymbols.has('BTC-USDT'),
      true,
    );
    model.cancelClose('BTC-USDT');
    assert.equal(
      model.state$.value.confirmingCloseSymbols.has('BTC-USDT'),
      false,
    );
    model.stop();
  });

  it('sends a strategy instance only when a symbol has one open strategy lot', () => {
    const rows = [
      { symbol: 'LINK-USDT', status: 'Open' as const, decisionId: 'daily-1' },
      { symbol: 'BTC-USDT', status: 'Closed' as const, decisionId: 'old-1' },
    ];
    assert.equal(strategyInstanceForClose(rows, 'LINK-USDT'), 'daily-1');
    assert.equal(
      strategyInstanceForClose(
        [
          ...rows,
          { symbol: 'LINK-USDT', status: 'Open', decisionId: 'daily-2' },
        ],
        'LINK-USDT',
      ),
      undefined,
    );
  });
});
