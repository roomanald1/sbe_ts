import { useEffect, useMemo, useState } from 'react';
import { AutoTraderPageModel } from '../models/AutoTraderPageModel';
import { AutoTraderExitPolicyModel } from '../models/AutoTraderExitPolicyModel';
import { AutoTraderOutcomesModel } from '../models/AutoTraderOutcomesModel';
import { useBehaviorSnapshot } from '@workspace/ui-platform';
import {
  AutoTraderParametersDialog,
  AutoTraderSettingsDialog,
} from './AutoTraderDialogs';
import { AutoTraderExitPoliciesView } from './AutoTraderExitPoliciesView';
import { AutoTraderGlobalControlsSummary } from './AutoTraderGlobalControlsSummary';

export function AutoTrader() {
  const pageModel = useMemo(() => new AutoTraderPageModel(), []);
  const exitPolicyModel = useMemo(
    () =>
      new AutoTraderExitPolicyModel(
        pageModel.trader,
        new AutoTraderOutcomesModel(),
      ),
    [pageModel],
  );
  const [exitPoliciesOpen, setExitPoliciesOpen] = useState(false);
  const [pendingControl, setPendingControl] = useState<
    'entries' | 'master' | null
  >(null);
  useEffect(() => {
    pageModel.start();
    return () => pageModel.stop();
  }, [pageModel]);
  const page = useBehaviorSnapshot(pageModel.state$);
  const model = pageModel.trader;
  const state = page.trader;
  const { settingsOpen, parametersOpen } = page;
  return (
    <section
      className={
        'feed-section auto-trader-section' +
        (settingsOpen || parametersOpen ? ' has-open-popup' : '')
      }
      aria-label="Auto Trader"
    >
      <div className="auto-trader-content">
        <div
          className="auto-trader-controls-toolbar"
          aria-label="Paper execution controls"
        >
          <span
            className={`auto-trader-control-state ${state.enabled ? 'is-active' : ''}`}
            role="status"
          >
            <i aria-hidden="true" />
            {state.loading
              ? 'Connecting'
              : state.enabled
                ? 'AutoTrader master enabled'
                : 'AutoTrader master disabled'}
          </span>
          <span className="auto-trader-paper-mode">Paper execution</span>
          <button
            className="auto-trader-control-action"
            type="button"
            aria-haspopup="dialog"
            aria-expanded={pendingControl === 'master'}
            aria-controls="auto-trader-state-confirmation"
            disabled={state.loading || state.busy}
            onClick={() => setPendingControl('master')}
          >
            {state.busy
              ? 'Working…'
              : state.enabled
                ? 'Disable AutoTrader'
                : 'Enable AutoTrader'}
          </button>
          <button
            className="auto-trader-control-action"
            type="button"
            aria-haspopup="dialog"
            aria-expanded={pendingControl === 'entries'}
            aria-controls="auto-trader-state-confirmation"
            disabled={
              state.loading || state.busy || state.entriesPaused === null
            }
            onClick={() => setPendingControl('entries')}
          >
            {state.busy
              ? 'Working…'
              : state.entriesPaused === null
                ? 'Entry pause unavailable'
                : state.entriesPaused
                  ? 'Resume entries'
                  : 'Pause new entries'}
          </button>
          <details className="auto-trader-advanced-controls">
            <summary>Advanced</summary>
            <div className="auto-trader-advanced-menu">
              <button
                className="auto-trader-parameters-button"
                type="button"
                aria-expanded={parametersOpen}
                aria-haspopup="dialog"
                disabled={state.loading}
                onClick={() => pageModel.toggleParameters()}
              >
                View parameters
              </button>
              <button
                className="auto-trader-settings-button"
                type="button"
                aria-expanded={settingsOpen}
                aria-haspopup="dialog"
                disabled={state.loading}
                onClick={() => pageModel.toggleSettings()}
              >
                Settings
              </button>
            </div>
          </details>
        </div>
        {pendingControl !== null && (
          <div
            className="auto-trader-state-confirmation"
            id="auto-trader-state-confirmation"
            role="dialog"
            aria-label="Confirm AutoTrader state change"
            aria-labelledby="auto-trader-state-confirmation-title"
            aria-describedby="auto-trader-state-confirmation-description"
          >
            <strong id="auto-trader-state-confirmation-title">
              {pendingControl === 'entries'
                ? state.entriesPaused
                  ? 'Resume new paper entries?'
                  : 'Pause new paper entries?'
                : state.enabled
                  ? 'Disable the AutoTrader master control?'
                  : 'Enable the AutoTrader master control?'}
            </strong>
            <p id="auto-trader-state-confirmation-description">
              {pendingControl === 'entries'
                ? 'This pauses new AutoTrader entries only. The master control and existing position management remain unchanged. Execution stays paper-only.'
                : 'This changes the AutoTrader master control. Disabling the master can affect AutoTrader-owned protective-stop arming; use Pause new entries when you only intend to block new entries. Execution stays paper-only.'}
            </p>
            <button
              type="button"
              disabled={state.busy}
              onClick={async () => {
                if (pendingControl === 'entries') {
                  await pageModel.setEntriesPaused(!state.entriesPaused);
                } else {
                  await pageModel.setEnabled(!state.enabled);
                }
                setPendingControl(null);
              }}
            >
              Confirm{' '}
              {pendingControl === 'entries'
                ? state.entriesPaused
                  ? 'resume entries'
                  : 'pause entries'
                : state.enabled
                  ? 'disable master'
                  : 'enable master'}
            </button>
            <button
              type="button"
              disabled={state.busy}
              onClick={() => setPendingControl(null)}
            >
              Cancel
            </button>
          </div>
        )}
        <div className="auto-trader-settings-anchor">
          {parametersOpen && (
            <AutoTraderParametersDialog
              state={state}
              onClose={() => pageModel.closeParameters()}
            />
          )}
          {settingsOpen && (
            <AutoTraderSettingsDialog
              state={state}
              model={model}
              onClose={() => pageModel.closeSettings()}
            />
          )}
        </div>
        <AutoTraderGlobalControlsSummary
          state={state}
          onViewLearnedPolicies={() => setExitPoliciesOpen((open) => !open)}
          learnedPoliciesOpen={exitPoliciesOpen}
        />
        <div id="autotrader-exit-policies" hidden={!exitPoliciesOpen}>
          {exitPoliciesOpen && (
            <AutoTraderExitPoliciesView model={exitPolicyModel} />
          )}
        </div>
        {!state.auditHealthy && (
          <div className="auto-trader-audit-alert" role="alert">
            <strong>
              Audit persistence degraded · new strategy entries paused
            </strong>
            <span>
              Decision queue {state.decisionAuditQueueDepth.toLocaleString()} ·
              execution queue {state.executionAuditQueueDepth.toLocaleString()}{' '}
              · {state.auditDroppedEvents.toLocaleString()} audit events
              dropped.{' '}
              {state.auditFailureLatched
                ? 'Restore AutoTrader audit storage, then restart Auto Trader to clear the latched queue overflow.'
                : 'Auto Trader will resume entries after queued audit writes recover.'}{' '}
            </span>
          </div>
        )}
        {state.auditCoalescedDecisions > 0 && (
          <p className="auto-trader-audit-coalesced" role="status">
            Coalesced {state.auditCoalescedDecisions.toLocaleString()}{' '}
            superseded rejected/skipped decision audits for symbols with newer
            decisions.
          </p>
        )}
        {state.error && (
          <p className="auto-trader-error" role="alert">
            {state.error}
          </p>
        )}
      </div>
    </section>
  );
}
