# UI Read Service

This independently deployed Rust service owns dashboard-only reporting reads. It is deliberately separate from AutoTrader and opens the existing AutoTrader state SQLite database read-only. It does not own trading state, accept mutations, write audit rows, or change trading decisions.

## API v1

| Route | Source | Bounds and semantics |
|---|---|---|
| `GET /api/ui/v1/autotrader/audit` | `auto_trader_audit_events` in the active paper-account epoch SQLite file | `limit` 1–10,000 (default 1,000), `cursor`, `stage`, `since`, `execution`, or at most 500 bounded `decision_ids`; decision-ID lookups require the existing stage/time index, return at most 10,000 rows/64 MiB (2 MiB/row), and fail explicitly on overflow. Response includes `nextCursor`, `sourceStatus`, retrieval time, read-only provenance, and the 3-second SQL deadline. |
| `GET /api/ui/v1/autotrader/funnel?window=1h\|24h\|7d` | Same persisted canonical audit events and persisted queue-loss watermark stage | One selected window per request; at most 250,000 contributing rows, 64 MiB total payload and 1 MiB per row; canonical opportunity/decision/order/fill identities remain distinct; incomplete coverage stays partial/unknown. Existing DB files without the audit table are unavailable, not empty. |
| `GET /api/ui/v1/scout/decision-funnel?window=latest\|1h\|24h\|7d` | `scout_records` in all 18 existing strategy-worker SQLite files | Fixed 18-partition manifest; max 4 partitions concurrently; page 0–1,000 and size 1–100; one shared request timestamp; each partition query is read-only with a 250 ms busy timeout and 3-second SQL deadline; missing partitions remain failed coverage entries. |
| `GET /api/ui/v1/learning/evidence-gains` | `learning_evidence_gain_records` in existing `learning_state.sqlite` | Existing `since_ms` and stable (`before_observed_at_ms`, `before_record_id`) cursor; page limit clamps to 1–500; retained summary uses the canonical Learning projection. The query reads at most the existing 10,000-record retention cap and 64 MiB of payload, with a 2 MiB per-row ceiling. An observed-time index is created once at Learning service startup; older persisted databases without it use an explicitly reported, 3-second bounded legacy scan so historical rows remain readable while Learning is stopped. |
| `GET /health` | Process health | Liveness only; not a data-freshness assertion. |

The process derives the active AutoTrader SQLite filename from `AUTO_TRADER_STATE_FILE` and the existing `PAPER_ACCOUNT_EPOCH_FILE` marker; Learning uses `LEARNING_STATE_FILE`; Scout uses the existing `SCOUT_READ_ROOT` worker-directory mount. Compose mounts all source volumes read-only. Each SQLite connection uses `SQLITE_OPEN_READ_ONLY`, `query_only`, a 250 ms busy timeout, a 512 KiB page cache, file-backed temporary storage, disabled mmap, and a 3-second progress-handler deadline. Four top-level requests may run concurrently; further requests get a structured 503 instead of queuing unbounded work. Expensive work runs on Tokio's blocking pool, never in AutoTrader, Learning, or Scout workers.

`sourceStatus=unavailable`, API 503, and funnel `completeness.status=unknown` are distinct from an observed zero. `provenance.retrievedAtMs` is the read-service retrieval time, not a claim about the newest event. The existing audit payload timestamp remains the event-time authority.

## Ownership migration status

AutoTrader audit pagination, execution-audit lookup, and funnel aggregation have moved out of the AutoTrader router and browser-RSocket allowlist. React consumers in Diagnostics, Learning audit history, and Outcomes execution/audit history now call this service. AutoTrader still owns the canonical audit writer and trading-control APIs.

Persisted Learning evidence-gain history now has a UI Read Service endpoint; the legacy Learning endpoint remains registered until service/external contract ownership is confirmed. Diagnostics Scout decision-funnel reporting is now served by the UI service, with the obsolete Strategy worker GET and Learning coordinator fanout removed. Scout candidate `/outcomes` GET/POST remain on their existing API. Learning dynamic evidence-request coverage and Position Management ledger reporting are not yet migrated. Their routes remain registered while source/consumer contracts are being mapped; operational, internal service-to-service, health, and trading-correctness routes remain with their owners. Do not remove those routes based on UI callsites alone.
