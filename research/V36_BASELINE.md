# V36 Baseline and Gate Status

Status recorded 2026-12-18. This is an evidence register, not an assertion that v35 has passed.

## Authority and scope

- Governing plan: [V36_MACRO.md](./V36_MACRO.md), revision 3.
- Repository revision observed at WP0 start: `89688d27e184b4b6369deb7d9cdda03e0b83df58`.
- Operator direction for this task: prioritize v36 and ignore v35 execution. This directs work sequencing; it does **not** turn unverified v35 evidence into an accepted baseline.
- V35 acceptance status: **UNVERIFIED / NOT ACCEPTED FOR V36 BASELINE PURPOSES**. The current [V35_ACCEPTANCE_MATRIX.md](./V35_ACCEPTANCE_MATRIX.md) labels canonical opportunity production membership blocked, production lifecycle partial, and performance/load and other operational gates outstanding. This project is not attempting to close those gates.

## Required baseline fields

| Field | Status | Evidence / limitation |
|---|---|---|
| Exact repository revision | Recorded | `89688d27e184b4b6369deb7d9cdda03e0b83df58`; working tree was clean at the point recorded. |
| Accepted v35 runtime benchmark artifact and thresholds | **UNVERIFIED** | Preparation evidence is historical/stale for several areas; no accepted runtime benchmark artifact was confirmed. Proposed v35 targets in planning documents are not treated as accepted requirements. |
| Risk/configuration snapshot | **UNVERIFIED** | No live settings or runtime database were read for this task. |
| Financial reconciliation acceptance | **UNVERIFIED** | Quick preparation found recent snapshot/reconciliation/health files but did not evaluate acceptance; the V35 matrix reports unresolved financial evidence. |
| Learning/promotion contract, effective-N and eligibility | **PARTIAL / UNVERIFIED AS V36 BASELINE** | Existing Learning contracts and v35 matrix are present, but no operator-approved frozen v36 baseline contract was identified. |
| Passive collector approval/status | **UNVERIFIED** | Static source inspection does not establish what is currently running. No runtime inspection or collection start/expansion was performed. |

## Preparation evidence

`python3 scripts/local/prepare.py --mode quick` reported `REVIEW_REQUIRED`, `bundle_verify=FAILED`, `acceptance=NOT_EVALUATED`, stale feedback/Learning/profile/performance evidence and a historical regression baseline with failures. A bounded `just diagnose quick --seconds 10` produced a repair brief but exited nonzero; it reported an exited `v36-backup-paper-ext4` container and an unknown container inventory. These diagnostics are not a deployment/readiness determination and were not used to infer v35 acceptance.

Latest source-refreshed preparation after the Wave 1/WP8 edits: `/home/ronnie/.cache/sbe-diagnostics/preparation_report-zq2vjmvy.json` — `REVIEW_REQUIRED`, acceptance `NOT_EVALUATED`; work-package generation and bundle verification completed, with 0 bundle blockers but 3 verified and 8 stale evidence items. Financial snapshot is marked `BLOCKED`, reconciliation/health `PROVISIONAL`, and feedback/Learning/profile/performance are stale. The historical regression baseline is 582 hours old and reports `BASELINE_HAS_FAILURES` (3/8); it is not current evidence. `just diff-check` passed in the current worktree. No full acceptance claim follows from preparation completion.

## Decision

Proceed with the repository-only WP0 feasibility audit at the operator's direction. Keep every baseline field above explicitly unverified until its authoritative evidence is supplied and accepted. No provider purchase, passive collection, runtime mutation, deployment, live activation or trading-setting change is in scope.

## V36 Decision Funnel gate-evidence checkpoint — 2026-12-21

This checkpoint records the current implementation slice without treating local source tests as deployed-data or sustained-load acceptance. The governing gate-evidence child remains open (`sbe_ts-q8or.11.26.12.3`); its UI parent remains open as well.

| Acceptance area | Implementation evidence | Validation evidence | Runtime / operator result | Status |
|---|---|---|---|---|
| Canonical gate contract and actual producer boundaries | Versioned gate records now carry strategy/config identity, decision/attempt identity, stage, sequence, outcome, timestamp and terminal marker. Current producers cover overall live evaluator result, daily worker result, order submission attempt, successful PM response, and definitive PM rejection. | Strategy `cargo check --features service --lib` passed. AutoTrader gate-payload tests passed 5/5, including success-only order acceptance. | Per-predicate strategy gates and explicit eligibility/freshness, risk/allocation and instrument-validation boundaries are not yet covered. No deployed event sample was verified. | **PARTIAL** |
| Bounded audit persistence | Canonical records are promoted through the existing bounded AuditQueue and retained by compact SQLite payload projection. Enqueue remains asynchronous. | AutoTrader audit queue/payload focused tests passed 5/5. | No production queue pressure, event-volume or write-latency measurement after the added records is available. | **PARTIAL** |
| Read Service counts, filtering and pagination | Bounded selected-range scan aggregates only versioned gate records, discloses legacy missing-evidence and scan truncation, filters exact gate/outcome, and counts the lowest-sequence terminal failed gate per decision. Stable cursor pagination remains server-side. | Read Service suite passed 24/24. | No live database query result or real >1,000-record matching population was demonstrated after producer changes. | **PARTIAL** |
| Decision Funnel UI | Expandable recorded-stage gate rows use Read Service counts and gate-to-explorer filtering; duplicate page-local gate/reason breakdown was removed. Unknown and partial coverage remain explicit. | Focused React Model and Diagnostics tests passed 79/79; production build passed. | Browser did not have the new Read Service and producer deployment. Real 5-minute/custom gate filtering, ordered persisted trace, exact terminal reason and paging beyond 1,000 remain unverified. | **PARTIAL** |
| Visual acceptance | Shared app theme foundation now includes blue/navy accents, deeper panel surfaces, responsive shell spacing and stronger focus styling. Local browser CSS viewport dimensions were set and verified at 1440×900, 1024×768 and 400×286 with no horizontal document overflow. | React build and focused tests above passed. | Required fresh screenshots at all three exact viewports and deployed visual review have not been captured. | **PARTIAL** |
| Sustained dashboard and Read Service reliability | No source-level change removes concurrency limits or adds synchronous per-gate writes/network calls. | No post-change 10-minute sustained concurrent dashboard run was executed. | Permit hold/blocking-queue/query distributions, audit queue pressure, request failures, timeouts/503s and browser aborts after added records are **unverified**. | **UNVERIFIED** |

No service was restarted, deployed, or given trading/settings/safety/Learning-promotion actions. Keep V36 open until uncovered producer boundaries, deployed real-evidence interactions, exact screenshots and post-change sustained-load reporting all pass their gates.
