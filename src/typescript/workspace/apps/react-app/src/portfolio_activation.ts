import { autoTraderRpc } from './auto_trader_rsocket';

export type PortfolioEntryState = {
  status: 'enabled' | 'disabled' | 'blocked' | string;
  executionMode: 'paper' | 'paper_long_only' | 'disabled' | string;
  executionDestination: string | null;
  allocationPoolId: string | null;
  [key: string]: unknown;
};

export type PortfolioRevisionState = {
  schemaVersion: number;
  revisionId: string;
  revision: number;
  createdAtMs: number;
  provenance: string;
  entries: Record<string, PortfolioEntryState>;
  [key: string]: unknown;
};

export type PortfolioRuntimeState = {
  activeRevision: PortfolioRevisionState | null;
  revisionHistory: Record<string, PortfolioRevisionState>;
  learningPromotionEnabled: boolean;
};

type AutoTraderRequester = typeof autoTraderRpc;

async function readJson<T>(response: Response): Promise<T> {
  if (!response.ok) {
    const detail = await response.text();
    throw new Error(detail || `AutoTrader returned ${response.status}`);
  }
  return (await response.json()) as T;
}

export async function loadPortfolioRuntimeState(
  request: AutoTraderRequester = autoTraderRpc,
): Promise<PortfolioRuntimeState> {
  return readJson<PortfolioRuntimeState>(
    await request('GET', '/positions/auto-trader/portfolio'),
  );
}

export function portfolioEntryProposal(
  activeRevision: PortfolioRevisionState,
  strategyId: string,
  enabled: boolean,
  sourceKind: 'historical' | 'configuration_fixture' | 'native_metadata_only',
  executionMode = 'paper',
): PortfolioRevisionState {
  const existing = activeRevision.entries[strategyId];
  if (!existing)
    throw new Error(`${strategyId} is absent from the active revision`);
  if (existing.status === 'blocked' && enabled)
    throw new Error(`${strategyId} is blocked by the authoritative portfolio`);

  const entries = { ...activeRevision.entries };
  entries[strategyId] = {
    ...existing,
    status: enabled ? 'enabled' : 'disabled',
    executionMode: enabled ? executionMode : 'disabled',
    executionDestination: enabled ? 'paper_exchange' : null,
    allocationPoolId:
      enabled && sourceKind === 'configuration_fixture'
        ? 'qepr_shared'
        : existing.allocationPoolId,
  };
  return { ...activeRevision, entries };
}

export async function activatePortfolioEntry(
  activeRevision: PortfolioRevisionState,
  strategyId: string,
  enabled: boolean,
  sourceKind: 'historical' | 'configuration_fixture' | 'native_metadata_only',
  request: AutoTraderRequester = autoTraderRpc,
  executionMode = 'paper',
): Promise<PortfolioRuntimeState> {
  const proposedRevision = portfolioEntryProposal(
    activeRevision,
    strategyId,
    enabled,
    sourceKind,
    executionMode,
  );
  return readJson<PortfolioRuntimeState>(
    await request('PUT', '/positions/auto-trader/portfolio', {
      expectedActiveRevisionId: activeRevision.revisionId,
      proposedRevision,
    }),
  );
}

export async function rollbackPortfolioRevision(
  activeRevision: PortfolioRevisionState,
  targetRevisionId: string,
  request: AutoTraderRequester = autoTraderRpc,
): Promise<PortfolioRuntimeState> {
  return readJson<PortfolioRuntimeState>(
    await request('POST', '/positions/auto-trader/portfolio', {
      expectedActiveRevisionId: activeRevision.revisionId,
      targetRevisionId,
    }),
  );
}
