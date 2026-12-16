# SBE Diagnostics 1.2.0
One public CLI: `python3 -u scripts/diagnostics/diagnose.py MODE [options]` from repo root. Use narrowest applicable mode; read compact briefs first. Reuse existing reports. `MODE --help` gives options. Compatibility implementation modules remain installed; no need to know their versions.

| Problem | Mode and arguments | First output |
|---|---|---|
| Health | `quick` or `all --seconds 30` | repair-packet.txt (automatic bounded investigation) |
| Pipeline / financial / trade / learning / funnel | `pipeline`, `financial`, `trade`, `learning`, `funnel` | console / report.json |
| Insights/audit/Scout resources | `insights`, `audit`, `scouts` with `--seconds N` (5–900; use one bounded interval) | repair-brief.txt |
| Regression | `compare --baseline OLD.zip --current NEW.zip` | repair-brief.txt |
| Source/callers/tests | `source --current REPORT.zip` | source-brief.txt |
| Thread profiling | `profile --current REPORT.zip --container NAME --seconds 20` | source-brief.txt |
| Runtime attribution | `attribute --current REPORT.zip --attribution FILE.json --sql FILE.json` | source-brief.txt |
| SQLite plans | `sqlite --current PROFILE.zip --container NAME` | repair-brief.txt |
| SQL instrumentation | `sql-metrics --current SQLITE.zip` (optional `--before`, `--after`) | repair-brief.txt |
| Errors | `errors --since 15m --tail 5000` | repair-brief.txt / method-context.txt |
| Communication topology | `topology` | report.json |
| Error method packets | `error-packet --current ERRORS.zip --limit 1 --beads` | repair-packet.txt |
| Cross-service rejection trace | `trace --current ERRORS.zip --limit 1 --beads` | repair-packet.txt |
| Condition-level cause | `root-cause --current ERRORS.zip` (or trace ZIP; `--offline` skips status) | repair-brief.txt |
| Message timing | `messages --since 15m --tail 2000` or `messages --current ERRORS.zip` | repair-brief.txt / counter-contract.json |
| Retention | `cleanup --reports --packages` (preview; `--apply` explicit) | console |
| Version and tests | `version`, `test -q`, `capabilities` | console |

Trace is static/log correlation, not exact transport timing. Current status is not rejection-time evidence. Lexical matches are candidates; do not infer actual deployed reachability. SQL plans are not measured cost. Financial adapters may report missing evidence. Preserve financial and audit records and pinned baselines. Missing metrics are UNKNOWN, not zero. No model calls, automatic fixes or trading mutations. Some legacy modules return nonzero on detected faults. Reports default to Windows Downloads. Cleanup conservatively prunes only recognized ZIPs; extracted evidence and unclassified/audit/financial reports are retained. Pin with `--keep PATH` or a matching `.zip.keep` sidecar. Run cleanup only after reports are no longer in use. See installer guidance for local changes. Do not repeat sampling or search whole source when packet sufficient.

`all --seconds 30 --budget 300` chains health, source, errors, condition checks and cross-service trace when evidence warrants. `--current REPORT.zip --errors-report ERRORS.zip --offline` reuses existing evidence with no live probes. `--health-only` skips follow-ups; `health-raw` retains original collector. Compare previous all report automatically where available; use `--baseline` to pin comparison. No exact transport timing or causal acceptance inferred. Mixed all reports protected from cleanup; automatic deletion not enabled.

Message timing pairs explicit `sbe.message.v1` observations by boundary, message and attempt. Same-process monotonic or declared shared-clock timestamps only; missing/ambiguous stages are unknown. Historical log gaps are not transport timing. `all --messages` includes the bounded timing investigation; offline mode uses existing error evidence only. Rust producers must implement the exported contract for measured timing. Trace IDs and parent links support correlation, not financial acceptance. Timing archives are protected from cleanup.

## 1.3 condition investigations
`just diagnose root-cause --current REPORT.zip --offline` reuses broad or error evidence, including nested financial adapter output. Optional `--errors-report` adds a separate error archive. Without `--offline`, one bounded AutoTrader status request is made. `all` automatically invokes the expanded rule engine, including when no logs are available. Historical symptoms, current/archived status, and evidence gaps are separate. Rules cover admission pause, audit gate, profile predicates, stale decisions, fresh marks, Scout queue and ingress, reconciliation inputs and financial contracts. Checkpoint, FX and Scout assignment remain UNKNOWN pending exact condition evidence. Reported log counts are not unique requests. No automatic remediation.

## Operational acceptance (1.4)
`just diagnose acceptance --current REPORT.zip` evaluates existing health evidence without service calls. `just diagnose acceptance --seconds 30` collects one bounded health interval and preserves the original evidence. `all` includes acceptance.json and acceptance-summary.txt without extra probes. SIM-00 through SIM-06 gates distinguish FAIL, BLOCKED, WARN, UNVERIFIED and PASS_SAMPLE. Idle Scout thresholds (1000 reads/s, 10% throttling) are provisional; workload equivalence is not assumed. Short samples never close work packages. Formal evidence for financial lifecycle, UI, exact durability, steady-state and 24h stability remains required. No Beads changes or automatic remediation. Exit 1 denotes not accepted; collection failure returns 2.
