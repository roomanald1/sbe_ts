const path = require('node:path');
const fs = require('node:fs');
const { createRequire } = require('node:module');

const app = path.resolve(
    __dirname,
    '../../src/typescript/workspace/apps/react-app'
);

const appRequire = createRequire(
    path.join(app, 'package.json')
);

const {
    BufferEncoders,
    RSocketClient
} = appRequire('rsocket-core');

const WebSocketClient =
    appRequire('rsocket-websocket-client').default;

const services = {
  "learning": 10110,
  "autotrader": 10109,
  "insights": 10111,
  "positions": 10105,
  "paper_exchange": 10106
};
const allowedRoutes = {
  "learning": [
    "/summary",
    "/profiles",
    "/decision-funnel",
    "/outcomes",
    "/status",
    "/decision-snapshot",
    "/evidence-requests",
    "/evidence-gains",
    "/scout-feedback-ingress"
  ],
  "autotrader": [
    "/internal/learning-feedback-queues",
    "/internal/monitoring-metrics",
    "/internal/strategy/open-position-counts",
    "/internal/strategy/configured-candidates",
    "/internal/strategy/configured-candidates/state",
    "/internal/strategy/configured-candidates/frozen",
    "/internal/strategy/configured-candidates/paper-approvals",
    "/internal/strategy/configured-candidates/observations",
    "/positions/auto-trader",
    "/positions/auto-trader/parameters",
    "/positions/auto-trader/portfolio",
    "/positions/auto-trader/activity",
    "/positions/auto-trader/dated-carry",
    "/positions/auto-trader/dated-carry/path",
    "/positions/auto-trader/trade-price-path"
  ],
  "insights": [
    "/internal/strategy-snapshot-history",
    "/internal/diagnostics/historical-audit-reads",
    "/signals/auto-trader-decision-quality",
    "/signals/auto-trader-execution-quality",
    "/signals/auto-trader-audit",
    "/signals/auto-trader-funnel",
    "/signals/auto-trader-funnel-details"
  ],
  "positions": [
    "/positions",
    "/positions/account",
    "/positions/realized-pnl",
    "/positions/fee-summary",
    "/positions/financial-snapshot",
    "/positions/operational",
    "/positions/orders",
    "/positions/orders/open",
    "/positions/fee-rates",
    "/positions/usd-rates",
    "/positions/barriers",
    "/internal/persistence-timing",
    "/positions/trades",
    "/positions/portfolio-evidence/intervals"
  ],
  "paper_exchange": [
    "/internal/financial/evidence",
    "/internal/financial/fee-schedules",
    "/internal/financial/settled-executions",
    "/internal/market-mark",
    "/internal/market-mark-evidence",
        "/internal/market-histories",
    "/internal/orders/match/ledger"
  ]
};
const allowed = Object.fromEntries(Object.entries(allowedRoutes).map(([k,v]) => [k,new Set(v)]));

async function main() {
    const input = JSON.parse(fs.readFileSync(0, 'utf8'));

    const maxBytes = Number(input.max_bytes ?? 4000000);
    if (!Number.isInteger(maxBytes) ||
        maxBytes < 1 || maxBytes > 64000000) {
        throw new Error('Invalid response size limit');
    }
    const timeoutMs = Number(input.timeout_ms ?? 8000);
    if (!Number.isInteger(timeoutMs) || timeoutMs < 1000 || timeoutMs > 120000) {
        throw new Error('Invalid bounded RSocket timeout');
    }

    const service = input.service;
    const routePath = input.route;
    let route = routePath;
    const requestQuery = new URLSearchParams();

    if (!services[service] ||
        !allowed[service].has(routePath)) {
        throw new Error('Route not in read-only allowlist');
    }

    if (input.since !== undefined) {
        const permitted = new Set([
            '/signals/auto-trader-decision-quality',
            '/signals/auto-trader-execution-quality',
            '/signals/auto-trader-audit'
        ]);

        if (service !== 'insights' || !permitted.has(routePath)) {
            throw new Error('Time window unsupported for this route');
        }

        if (!Number.isSafeInteger(input.since) ||
            input.since < Date.now() - (routePath === '/signals/auto-trader-audit' ? 7 : 31) * 86400000 ||
            input.since > Date.now()) {
            throw new Error('Invalid since timestamp');
        }

        requestQuery.set('since', String(input.since));
    }

    if (input.params !== undefined) {
        if (!((service === 'learning' && ['/decision-funnel', '/evidence-requests'].includes(routePath)) ||
              (service === 'autotrader' && routePath === '/positions/auto-trader/trade-price-path') ||
              (service === 'autotrader' && routePath === '/positions/auto-trader/dated-carry/path') ||
              (service === 'positions' && ['/positions/trades', '/positions/portfolio-evidence/intervals', '/positions/operational'].includes(routePath)) ||
              (service === 'insights' && ['/internal/strategy-snapshot-history', '/signals/auto-trader-audit', '/signals/auto-trader-funnel-details'].includes(routePath)) ||
              (service === 'paper_exchange' && ['/internal/financial/evidence', '/internal/financial/fee-schedules', '/internal/financial/settled-executions', '/internal/market-mark', '/internal/market-mark-evidence', '/internal/market-histories', '/internal/orders/match/ledger'].includes(routePath))) ||
            input.params === null || typeof input.params !== 'object' ||
            Array.isArray(input.params)) {
            throw new Error('Query parameters unsupported for this route');
        }
        const allowedParams = new Set([
            'symbol', 'symbols', 'execution_ids', 'source', 'at_utc_ms', 'since_ms', 'before_ms', 'limit', 'offset', 'after_cursor', 'after_ms',
            'through_cursor', 'through_epoch'
        ]);
        const routeParams = service === 'insights' && routePath === '/internal/strategy-snapshot-history'
            ? new Set(['symbol', 'fromMs', 'throughMs', 'limit', 'newestFirst'])
            : service === 'learning'
            ? routePath === '/evidence-requests'
                ? new Set(['symbol', 'strategy', 'profile_id'])
                : new Set(['window', 'group_by', 'detail_source', 'page', 'page_size'])
            : service === 'insights'
            ? routePath === '/signals/auto-trader-audit'
                ? new Set(['stage', 'cursor', 'limit'])
                : routePath === '/signals/auto-trader-funnel-details'
                    ? new Set(['window', 'stage_family', 'symbol', 'symbol_unavailable', 'strategy', 'strategy_unavailable', 'reason_code', 'before_timestamp_ms', 'before_decision_id', 'before_stage', 'limit'])
                    : new Set()
            : service === 'autotrader'
                ? routePath === '/positions/auto-trader/dated-carry/path'
                    ? new Set(['future_symbol', 'entry_ms', 'after', 'limit'])
                    : new Set(['trade_id', 'scope', 'event_id', 'limit', 'after_timestamp_ms', 'after_cursor'])
            : service === 'paper_exchange'
            ? routePath === '/internal/market-mark'
                ? new Set(['symbol'])
                : routePath === '/internal/market-histories'
                    ? new Set(['held_symbols'])
                : routePath === '/internal/market-mark-evidence'
                    ? new Set(['symbol', 'after_cursor', 'limit', 'source_epoch', 'source_cursor', 'source_record_id'])
                : routePath === '/internal/orders/match/ledger'
                    ? new Set(['after_cursor', 'limit'])
                : routePath === '/internal/financial/fee-schedules'
                    ? new Set(['symbols', 'at_utc_ms'])
                : routePath === '/internal/financial/settled-executions'
                    ? new Set(['execution_ids'])
                : new Set(['after_cursor', 'limit', 'through_cursor', 'through_epoch'])
            : routePath === '/positions/portfolio-evidence/intervals'
                ? new Set(['after_cursor', 'after_ms', 'limit'])
                : allowedParams;
        for (const [key, value] of Object.entries(input.params)) {
            if (!routeParams.has(key)) {
                throw new Error(`Unsupported query parameter for ${service}${route}: ${key}`);
            }
            if (key === 'symbol') {
                if (typeof value !== 'string' || !/^[A-Za-z0-9._-]{1,64}$/.test(value)) {
                    throw new Error('Invalid symbol');
                }
            } else if (key === 'held_symbols') {
                if (service !== 'paper_exchange' || routePath !== '/internal/market-histories' ||
                    typeof value !== 'string' || Buffer.byteLength(value, 'utf8') > 2048 ||
                    value.split(',').length > 64 ||
                    value.split(',').some(symbol => !/^[A-Za-z0-9._-]{1,64}$/.test(symbol.trim()))) {
                    throw new Error('Invalid bounded Paper Exchange held-symbol query');
                }
            } else if (key === 'trade_id') {
                if (service !== 'autotrader' || routePath !== '/positions/auto-trader/trade-price-path' || typeof value !== 'string' || value.trim().length < 1 || value.length > 256 || /[\u0000-\u001f\u007f]/.test(value)) {
                    throw new Error('Invalid bounded AutoTrader price-path trade ID');
                }
            } else if (key === 'scope') {
                if (service !== 'autotrader' || routePath !== '/positions/auto-trader/trade-price-path' || !['pre_exit', 'post_exit'].includes(value)) {
                    throw new Error('Invalid AutoTrader price-path scope');
                }
            } else if (key === 'event_id') {
                if (service !== 'autotrader' || routePath !== '/positions/auto-trader/trade-price-path' || typeof value !== 'string' || value.length < 1 || value.length > 512 || /[\u0000-\u001f\u007f]/.test(value)) {
                    throw new Error('Invalid bounded AutoTrader price-path event ID');
                }
            } else if (key === 'future_symbol') {
                if (service !== 'autotrader' || routePath !== '/positions/auto-trader/dated-carry/path' || typeof value !== 'string' || !/^[A-Z0-9]+_[0-9]{6}$/.test(value)) {
                    throw new Error('Invalid exact dated-futures contract symbol');
                }
            } else if (key === 'strategy') {
                const validStrategy = service === 'learning'
                    ? typeof value === 'string' && /^live-[a-z0-9-]{1,56}$/.test(value)
                    : service === 'insights' && routePath === '/signals/auto-trader-funnel-details'
                        ? typeof value === 'string' && /^[A-Za-z0-9._:-]{1,64}$/.test(value)
                        : false;
                if (!validStrategy) {
                    throw new Error('Invalid strategy');
                }
            } else if (key === 'profile_id') {
                if (typeof value !== 'string' || !/^[A-Za-z0-9._:-]{1,128}$/.test(value)) {
                    throw new Error('Invalid Learning profile_id');
                }
            } else if (key === 'source') {
                if (typeof value !== 'string' || !['auto', 'manual'].includes(value)) {
                    throw new Error('Invalid positions.trades source');
                }
            } else if (key === 'symbols') {
                if (typeof value !== 'string' || value.length > 2048 || value.split(',').some(symbol => !/^[A-Za-z0-9._-]{1,64}$/.test(symbol))) {
                    throw new Error('Invalid paper_exchange fee-schedule symbols');
                }
            } else if (key === 'execution_ids') {
                const ids = typeof value === 'string' ? value.split(',').map(id => id.trim()).filter(Boolean) : [];
                if (typeof value !== 'string' || value.length > 8192 || ids.length < 1 || ids.length > 128 || new Set(ids).size !== ids.length || ids.some(id => id.length > 256 || /[\u0000-\u001f\u007f,]/.test(id))) {
                    throw new Error('Invalid bounded paper_exchange execution ID batch');
                }
            } else if (key === 'stage') {
                const auditStages = new Set([
                    'decision', 'strategy_rejection', 'strategy:evaluation',
                    'entry', 'entry_fill', 'entry_status', 'exit_fill',
                    'decision_queue_loss_watermark',
                    'dated_carry_entry', 'dated_carry_exit',
                    'dated_carry_signal_entry', 'dated_carry_signal_settlement'
                ]);
                if (service !== 'insights' || routePath !== '/signals/auto-trader-audit' || !auditStages.has(value)) {
                    throw new Error('Invalid bounded Insights audit stage');
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'window') {
                if (!['1h', '24h', '7d'].includes(value)) {
                    throw new Error('Invalid AutoTrader funnel window');
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'stage_family') {
                if (!['decision', 'strategy_evaluation', 'strategy_rejection', 'entry', 'entry_fill', 'entry_status', 'exit', 'dated_carry_entry', 'dated_carry_exit', 'other'].includes(value)) {
                    throw new Error('Invalid AutoTrader funnel stage family');
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'reason_code') {
                if (typeof value !== 'string' || !/^[a-z0-9_]{1,64}$/.test(value)) {
                    throw new Error('Invalid AutoTrader funnel reason code');
                }
            } else if (service === 'insights' && routePath === '/internal/strategy-snapshot-history' && key === 'newestFirst') {
                if (typeof value !== 'boolean') {
                    throw new Error('Invalid strategy snapshot newestFirst flag');
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && ['symbol_unavailable', 'strategy_unavailable'].includes(key)) {
                if (typeof value !== 'boolean') {
                    throw new Error(`Invalid ${key} flag`);
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'before_decision_id') {
                if (typeof value !== 'string' || value.length < 1 || value.length > 512 || /[\u0000-\u001f\u007f]/.test(value)) {
                    throw new Error('Invalid AutoTrader funnel detail cursor ID');
                }
            } else if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'before_stage') {
                if (typeof value !== 'string' || value.length < 1 || value.length > 128 || /[\u0000-\u001f\u007f]/.test(value)) {
                    throw new Error('Invalid AutoTrader funnel detail cursor stage');
                }
            } else if (key === 'through_epoch') {
                if (typeof value !== 'string' || !/^[A-Za-z0-9._:-]{1,128}$/.test(value)) {
                    throw new Error('Invalid paper_exchange financial evidence epoch');
                }
            } else if (service === 'paper_exchange' && routePath === '/internal/market-mark-evidence' && key === 'source_epoch') {
                if (typeof value !== 'string' || !/^[A-Za-z0-9._:-]{1,128}$/.test(value)) {
                    throw new Error('Invalid paper_exchange market mark source epoch');
                }
            } else if (service === 'paper_exchange' && routePath === '/internal/market-mark-evidence' && key === 'source_record_id') {
                if (typeof value !== 'string' || value.length < 1 || value.length > 512 || /[\u0000-\u001f\u007f]/.test(value)) {
                    throw new Error('Invalid paper_exchange market mark source record ID');
                }
            } else if (service === 'learning' && routePath === '/decision-funnel' && key === 'window') {
                if (!['latest', '1h', '24h', '7d'].includes(value)) {
                    throw new Error('Invalid decision-funnel time window');
                }
            } else if (service === 'learning' && routePath === '/decision-funnel' && key === 'group_by') {
                if (!['symbol', 'strategy', 'pair'].includes(value)) {
                    throw new Error('Invalid decision-funnel grouping');
                }
            } else if (service === 'learning' && routePath === '/decision-funnel' && key === 'detail_source') {
                if (!['planner_candidates', 'instances', 'outcomes'].includes(value)) {
                    throw new Error('Invalid decision-funnel detail source');
                }
            } else {
                if (!Number.isSafeInteger(value) || value < 0) {
                    throw new Error(`Invalid positions.trades ${key}`);
                }
                const routeLimit = service === 'insights' && routePath === '/internal/strategy-snapshot-history' ? 512 :
                    service === 'paper_exchange' && routePath === '/internal/orders/match/ledger' ? 500 :
                    service === 'autotrader' && routePath === '/positions/auto-trader/dated-carry/path' ? 500 :
                    service === 'insights' && routePath === '/signals/auto-trader-audit' ? 10000 :
                    service === 'insights' && routePath === '/signals/auto-trader-funnel-details' ? 64 : 1000;
                if (key === 'limit' && (value < 1 || value > routeLimit)) {
                    throw new Error(`page limit must be 1-${routeLimit}`);
                }
                if (key === 'cursor' && (service !== 'insights' || routePath !== '/signals/auto-trader-audit' || value < 1)) {
                    throw new Error('Invalid positive audit row cursor');
                }
                if (key === 'offset' && value > 100000) {
                    throw new Error('positions.trades offset exceeds the read bound');
                }
                if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && key === 'before_timestamp_ms' && !Number.isSafeInteger(value)) {
                    throw new Error('Invalid AutoTrader funnel detail cursor timestamp');
                }
            }
            requestQuery.set(key, String(value));
        }
        if (service === 'insights' && routePath === '/signals/auto-trader-audit' && typeof input.params.stage !== 'string') {
            throw new Error('A bounded audit stage is required');
        }
        if (service === 'insights' && routePath === '/signals/auto-trader-funnel-details' && !['1h', '24h', '7d'].includes(input.params.window)) {
            throw new Error('A bounded AutoTrader funnel window is required');
        }
        if (service === 'insights' && routePath === '/internal/strategy-snapshot-history') {
            const { fromMs, throughMs } = input.params;
            if (!Number.isSafeInteger(fromMs) || !Number.isSafeInteger(throughMs) ||
                fromMs < Date.now() - 86400000 || throughMs > Date.now() ||
                throughMs < fromMs || throughMs - fromMs > 3600000) {
                throw new Error('Strategy snapshot history must be a valid window of at most one hour within the last 24 hours');
            }
            if (input.params.newestFirst !== true) {
                throw new Error('Strategy snapshot history must be requested newest-first');
            }
        }
    }

    const suffix = requestQuery.toString();
    if (suffix) route = `${routePath}?${suffix}`;

    const url = `ws://127.0.0.1:${services[service]}`;

    const request = service === 'learning'
        ? {
            operation: ['/decision-funnel', '/outcomes', '/status'].includes(routePath) ? 'worker_route' : 'learning_route',
            request: {
                request_id: `${Date.now()}:${Math.random()}`,
                strategy: input.strategy ?? null,
                method: 'get',
                path: route,
                payload: null
            }
        }
        : {
            method: 'GET',
            path: route
        };

    const transport = new WebSocketClient(
        {
            url,
            wsCreator: address => new WebSocket(address)
        },
        BufferEncoders
    );

    const client = new RSocketClient({
        setup: {
            keepAlive: 30000,
            lifetime: 120000,
            dataMimeType: 'application/octet-stream',
            metadataMimeType: 'text/plain'
        },
        transport
    });

    let socket;
    let cancelRequest;
    let cancelConnect;
    let timer;

    const start = Date.now();

    try {
        const response = await new Promise((resolve, reject) => {
            timer = setTimeout(
                () => reject(new Error('RSocket timeout')),
                timeoutMs
            );

            client.connect().subscribe({
                onSubscribe: cancel => {
                    cancelConnect = cancel;
                },
                onError: reject,
                onComplete: connected => {
                    socket = connected;

                    socket.requestResponse({
                        data: Buffer.from(JSON.stringify(request))
                    }).subscribe({
                        onSubscribe: cancel => {
                            cancelRequest = cancel;
                        },
                        onError: reject,
                        onComplete: payload => {
                            try {
                                const raw = Buffer.from(
                                    payload.data || []
                                );

                                if (raw.length > maxBytes) {
                                    throw new Error(
                                        `Response exceeds limit: ${raw.length} > ${maxBytes} bytes`
                                    );
                                }

                                resolve({
                                    service,
                                    route,
                                    elapsed_ms: Date.now() - start,
                                    bytes: raw.length,
                                    response: JSON.parse(
                                        raw.toString('utf8')
                                    )
                                });
                            } catch (error) {
                                reject(error);
                            }
                        }
                    });
                }
            });
        });

        process.stdout.write(JSON.stringify(response) + '\n');

    } finally {
        clearTimeout(timer);

        try {
            if (typeof cancelRequest === 'function')
                cancelRequest();
        } catch {}

        try {
            if (typeof cancelConnect === 'function')
                cancelConnect();
        } catch {}

        try { socket?.close(); } catch {}
        try { client.close(); } catch {}
    }
}

main().catch(error => {
    console.error(JSON.stringify({
        status: 'BLOCKED',
        error: error.message
    }));
    process.exitCode = 1;
});
