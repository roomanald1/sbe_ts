# QEPR runtime visibility audit — 2026-12-21

This is a read-only source/runtime snapshot. It does not authorize configuration changes, activation, deployment, service restart, or trading actions. Candidate identity and status are deliberately separated: repository test fixtures are not proof that a production runtime loaded a candidate.

## Runtime evidence

- Source HEAD and AutoTrader/Read Service image revision label: `1ed0a3f94252c27d6765d83bdfa2d0ebb1d24c47`; AutoTrader image label reports `source-dirty=false`.
- AutoTrader image: `sha256:1287dc2d3e7dc3ca7c0ec6fc8ae7a4658da4abdaa80f3b6fe03424476854e96c`, image created `2026-12-21T12:28:42Z`; the running container was restarting (exit 101, restart count 61 at observation).
- Read Service image: `sha256:420c46b1e58a90325ca2a81b0b87d5d94473a13d379978453b4fb397e41aa4b6`, running.
- Web image: `sha256:a64c74a8c804e05c8d6f2dbd631fc16ea72e227445c5665e9a4403ea471b08d3`, running; it had no OCI source-revision label, so its exact source revision is unverified.
- AutoTrader logs repeatedly report a panic at `src/auto_trader/api/http_routes.rs:3261`: `Overlapping method route. Handler for POST /internal/strategy/configured-candidates/rollback already exists`. Browser requests to the AutoTrader RSocket/audit API time out while this service is unavailable. No service was restarted or modified during this audit.

## Source/API/UI evidence

- 23 of the 26 IDs have version-1 JSON fixtures under `src/rust/strategy/tests/fixtures/qepr_v1/configurations/`. The canonical config test `src/rust/strategy/tests/qepr_canonical_configs.rs` enumerates those 23, constructs `ConfiguredCandidate` values, checks version/source and disabled / `autoPromotion=false` defaults, and validates through the Strategy configured-evaluator catalogue. Fixture hashes and paths are in [the CSV matrix](./26-runtime-visibility-matrix.csv).
- The three native IDs `QEPR00270`, `QEPR00459`, `QEPR00743` have no executable candidate JSON fixture. Existing research metadata is not an executable detector/exit implementation. QEPR00743 has four distinct metadata exit-policy records; it must not be collapsed into a single executable config.
- Generic evaluation is implemented by `strategy::evaluate_candidate_entry` (`src/rust/strategy/src/configured_evaluation.rs`) and AutoTrader’s `evaluate_loaded_configured_candidates` (`src/rust/auto_trader/src/auto_trader/entry/cycle_entry.rs`). Signal emission is gated by exact identity and the paper/parity gate.
- `src/rust/auto_trader/src/auto_trader/api/settings_api.rs` enforces manual approval, exact configuration identity/hash and lifecycle constraints. `src/rust/auto_trader/src/auto_trader/api/http_routes.rs` exposes internal mutation/parity/rollback and observation routes, but no read-only all-candidate catalog. The React application contains no consumer of those configured-candidate routes. Thus source definitions/evaluator support exist for 23; production loaded/approved state is unverified, and the candidates are not discoverable through a UI catalog.
- No authenticated OKX account-capability client/route was found in the relevant source audit. Position Management’s typed validation remains fail-closed when authoritative account mode/position permissions are absent.
- Parity qualifications remain explicit: DE005 higher-timeframe timing mismatch; DE010 incomplete exhaustive export; MT001 and MT006 partial full-history coverage.

## Aggregate (do not conflate states)

| State | Count | Meaning |
|---|---:|---|
| Selected candidate IDs | 26 | Handoff checklist and frozen portfolio source agree on the exact ID set. |
| Source executable JSON definitions | 23 | Repository test fixtures only; not proof of production deployment/config discovery. |
| Metadata-only blocked candidates | 3 | QEPR00270, QEPR00459 and QEPR00743; no executable config in the repository fixture inventory. |
| Production loaded | 0 verified / 26 unverified | AutoTrader crash-loop prevents live confirmation. |
| Read-only catalog exposed | 0 | No catalog API/React consumer found in source. |
| Runtime disabled state | 0 verified / 26 unverified | Fixture defaults are disabled; live settings were not queried. |
| Explicit source blockers | 3 | Native detector/exit definitions missing. |

This is not a feature-acceptance result. Resolve the duplicate route registration under its active owner, then verify startup/config discovery and implement an existing-service-owned read-only catalog before claiming QEPR visibility. Do not restart or deploy as part of this audit.
