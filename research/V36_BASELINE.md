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
