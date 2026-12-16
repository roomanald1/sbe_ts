# Project Guidance

## Quick Tool Reference

Prefer these existing commands for their relevant tasks:

| Task | Command |
|---|---|
| Find symbol and callers | `just symbol CRATE NAME` |
| Investigate symbol and tests | `just symbol-report CRATE NAME` |
| Identify affected packages | `just affected TERM` |
| Analyse test failure log | `just failures LOG` |
| Review context growth | `just context --limit 5` |
| Discover existing tools | `just tools QUERY` |
| Run expensive or repeated tests | `just bounded COMMAND` |

Use targeted raw searches when these tools are insufficient.
Do not repeat equivalent searches already answered by a tool.
Treat lexical matches and affected-package rankings as candidates,
not verified dependencies or complete regression coverage.
Mandatory integration and acceptance gates remain unchanged.

## 1. Architecture and Scope

- React: `src/typescript/workspace/apps/react-app`; shared UI: `src/typescript/workspace/packages/ui-platform`.
- Rust services: `src/rust/` (`feed_handlers`, `insights`, `auto_trader`, `strategy`, `learning`, `position_management`, `paper_exchange`).
- Signal flow: `feed_handlers` → `insights` → `auto_trader` via `StrategySignal`; evaluators consume signals and position management handles execution.
- Scouts: `src/rust/strategy/src/scouts/`, not a standalone crate.
- Keep business logic in Rust; frontend models manage state and views render UI.
- Strategy entry/open-position decisions belong in `evaluate.rs`; preserve learned bounds and feedback attribution.
- Avoid editing generated SBE codecs unless protocols change. Update trade-ticket and Orders flows together for VWAP API changes.
- Reuse existing paper execution, scouting, learning, risk and execution infrastructure. Do not introduce duplicate systems.
- Stay within the requested scope. Make the smallest correct change and stop once verified.
- Preserve existing unrelated working-tree changes.
- Do not change live trading settings, deploy services or modify runtime databases without explicit authorisation.

## 2. Mandatory Tooling-First Workflow

Use existing deterministic tooling before manual exploration, data extraction, calculation or repeated model reasoning.

For substantial implementation tasks, the coordinator runs:

`python3 scripts/local/prepare.py --mode quick`

Review repository drift, affected work packages, diagnostic impact, contract candidates, evidence freshness and blockers.

- Reuse valid preparation reports; do not repeat preparation in every child agent.
- Use `--mode full` when fresh financial or integration evidence is required. Inspect individual results; full mode does not refresh every diagnostic.
- Use `--refresh-bundles` when relevant work-package inputs change.
- Inspect nested results. Successful process exit does not establish acceptance.
- Use `--help` to establish unfamiliar script interfaces instead of reading entire implementations.
- Do not recreate existing diagnostic capabilities in temporary scripts.
- Do not run every available diagnostic by default. Select tools according to the task and its acceptance requirements.
- Do not extend diagnostic tooling during implementation unless a demonstrated blocker requires it.
- Mandatory diagnostic-first workflow: run `just diagnose capabilities`, then `just diagnose MODE --help`; use the narrowest applicable mode and read its compact repair brief/investigation packet before manual source or runtime inspection. The central capability index is `scripts/diagnostics/CAPABILITIES.md`. Reuse valid reports and extend existing diagnostic capabilities for missing reusable evidence; do not create competing tools.

### Tool Selection

| Task | Preferred tooling |
|---|---|
| Repository preparation | `scripts/local/prepare.py` |
| Repository drift | `scripts/local/freshness_check.py` |
| Known Rust symbol investigation | `scripts/agent/efficiency/symbol_report.py` |
| Targeted definition and caller extraction | `scripts/agent/efficiency/symbol_lookup.py` |
| Repository and dependency discovery | Existing `scripts/local/` repository utilities |
| Discover existing diagnostic tools | `scripts/agent/efficiency/tool_catalog.py` |
| Work-package generation | `scripts/local/generate_work_packages.py` |
| Bundle verification | `scripts/local/bundle_verify.py` |
| Financial snapshot | `scripts/local/financial_snapshot.py` |
| Financial health and reconciliation | `scripts/local/financial_health.py`, `financial_reconciliation.py` |
| Runtime and learning analysis | Existing `scripts/local/` utilities |
| Database discovery and queries | `scripts/db/` |
| RSocket and API investigation | `scripts/api/` |
| Trading and quantitative diagnostics | `scripts/diagnostics/` |
| Regression selection and execution | `scripts/local/regression_runner.py` |
| Regression evidence reuse | `scripts/agent/efficiency/regression_identity.py` |
| Performance threshold evaluation | `scripts/local/performance_gate.py` |
| Bounded command execution | `scripts/agent/efficiency/bounded_run.py` |
| Context and token analysis | `scripts/agent/`, `.codex/session_review.py` |

Read relevant README files or `scripts/diagnostics/CODEX_INSTRUCTIONS.md` when unfamiliar with a tool. Do not repeatedly reload documentation already understood.

Evidence is stored under `~/.cache/sbe-diagnostics/`. Keep raw evidence on disk and consume compact summaries and explicit references.

## 3. Context, Navigation and Token Efficiency

### Context Management

- Keep active contexts below 100K tokens where practical; consider a fresh session above 150K. These are advisory targets, not execution limits.
- Use concise handovers instead of loading prior conversation histories. Read only relevant plan sections and avoid rereading unchanged files.
- Keep durable task context in Beads; use `bd remember` for verified reusable repository navigation and architecture.
- Prefer fresh specialist sessions and bounded work packages.
- Apply reasoning effort by task where configurable: LOW for routine UI and presentation, MEDIUM for coordination and routine implementation, HIGH for complex trading, financial, concurrency and Learning work.
- Monitor context at major task boundaries using the advisory indicators below. These are monitoring indicators only, not execution limits or mandatory handoff triggers. Continue beyond them when productive; prefer handoffs at natural implementation boundaries and allow native compaction to operate normally.
- Before compaction, persist verified reusable discoveries with `bd remember` and record task progress, evidence references, blockers and remaining work.
- After compaction, restore only essential context.
- Never reload entire plans, large logs, completed investigations or unrelated work packages without justification.
- Prefer compact structured handoffs over transferring complete conversation histories.
- Avoid repeating discovery performed by the coordinator or another specialist.
- Reuse confirmed evidence and source locations supplied in handoffs.
- Do not accumulate large tool outputs merely because the model supports a large context window.
- Complete bounded tasks and close specialist sessions when their work is finished.

### Repository Navigation

- Use memories injected by `bd prime` before searching. Query `bd memories <topic>` only when additional detail is needed.
- Consult available architectural memories for AutoTrader APIs, entry decisions, learning, scouting, strategy execution, React outcomes and runtime infrastructure.
- Save verified reusable paths, symbols, contracts and architectural relationships with `bd remember`. Avoid duplicate memories.
- Prefer existing source maps, symbol maps and repository indexes before broad searches.
- Search likely crates or directories first. Never run unrestricted root searches for common identifiers, ports, timestamps or numbers.
- Discover uncertain paths using `rg --files`; use targeted `rg`, `rg -l`, ast-grep and bounded excerpts.
- Prefer function and type inspection over reading entire large files.
- Avoid repeated or overlapping excerpts unless source changes or new evidence justify them.
- Exclude generated/build trees, vendor code and large logs unless relevant.
- Keep architectural navigation knowledge in Beads and repository indexes, not large inventories in AGENTS.md.

### Symbol-Level Investigation

For a known Rust symbol requiring implementation, dependency, test or change-impact investigation, prefer:

`python3 scripts/agent/efficiency/symbol_report.py SYMBOL --crate CRATE --limit 5 --brief`

The report provides:

- Target definition and source location.
- Cross-crate lexical references.
- Caller candidates.
- Related type candidates.
- Ranked direct, related and behavioural test candidates.
- Extracted assertions.
- Working-tree change-impact candidates.
- Suggested regression commands.
- Compact Markdown context brief.

The default brief is stored at:

`~/.cache/sbe-diagnostics/context-brief-CRATE-SYMBOL.md`

Use the following workflow:

1. Reuse an existing valid report or generate one if needed.
2. Read the compact context brief.
3. Inspect the target definition and relevant caller locations.
4. Inspect related types only where necessary to establish contracts.
5. Prioritise DIRECT and RELATED tests over BEHAVIOURAL candidates.
6. Verify relevant assertions and identify missing regression coverage.
7. Implement the smallest correct change.
8. Run appropriate focused and crate-level validation.

Additional rules:

- Use `--limit 5` by default; increase only when necessary.
- Use `--min-score 60` when behavioural results are excessively broad.
- Use `--show-all` only when investigating missing test candidates.
- Do not load the complete JSON report unless detailed evidence is required.
- Do not regenerate reports repeatedly unless relevant source has changed or the previous report is insufficient.
- Avoid repeating searches already answered by the report.
- Treat caller relationships, related types and cross-crate references as lexical candidates, not verified semantic dependencies.
- Behavioural relevance scores are ranking hints, not coverage probabilities.
- Generic strategy types and identifiers may produce irrelevant behavioural candidates.
- Unclassified Git changes are not necessarily unrelated.
- Extracted assertions do not establish complete test coverage.
- Verify actual source relationships before editing or recording architectural memories.
- Do not execute every suggested regression command automatically; select validation according to the actual change and acceptance requirements.

For simple definition or caller extraction, use the lighter-weight utility:

`python3 scripts/agent/efficiency/symbol_lookup.py SYMBOL --crate CRATE --definition --callers`

- Use `--references` when lexical reference enumeration is needed.
- Use `--definition` for targeted definition extraction.
- Use `--callers` to identify enclosing caller candidates.
- Prefer this utility when a full symbol report is unnecessary.
- Use targeted RTK reads, `rg`, ast-grep or rust-analyzer when structural discovery is insufficient.
- Do not run both symbol tools automatically for the same investigation.

### Command Efficiency

- Use the existing RTK integration and follow `RTK.md` without repeatedly rereading it.
- Use RTK for supported commands; run `sed`, `cat`, `bd` and `./nx` directly.
- Batch related searches, reads and edits; use known symbol and file locations instead of repeating searches.
- Prefer repository Justfile recipes; inspect `just --list` when needed.
- Prefer bounded, targeted output and avoid unnecessary tool calls or repeated status checks.
- Keep command output below approximately 20K characters where practical.
- Use `bounded_run.py` for commands expected to produce large outputs.
- Save larger outputs to disk and inspect bounded summaries.
- Preserve complete diagnostics when needed for verification.
- Use Context7 for unfamiliar/version-specific APIs and Python for deterministic transformations.
- Avoid repeated expensive commands, full database dumps and large API responses.
- Prefer server-side filtering, projection and pagination when supported.
- Do not request full payloads when only counts, summaries or selected fields are required.
- Use existing evidence files rather than repeatedly querying unchanged data.
- Do not suppress errors or truncate evidence in ways that prevent reliable validation.
- Avoid unnecessary parallel tool calls that retrieve overlapping information.

### Evidence and Regression Reuse

- Distinguish verified evidence from historical, provisional or candidate evidence.
- Reuse previous successful validation only when all relevant inputs remain unchanged and the prior result is applicable.
- Check source changes, configuration, fixtures, dependencies and execution environment before reusing regression evidence.
- Use `regression_identity.py` to identify potential reuse; do not treat identity candidates as automatic permission to skip tests.
- Prefer focused tests during implementation and consolidate broader regression checks at integration boundaries.
- Coordinate expensive Rust builds and avoid competing builds across agents.
- Do not repeat successful checks against unchanged inputs or unchanged failures without a new hypothesis. Avoid unnecessary preparation reports, builds and deployments.
- Record failed commands, failure details and evidence paths in handoffs.
- Do not weaken assertions, financial invariants or acceptance criteria merely to obtain passing tests.
- Do not treat a successful command, synthetic self-test, connectivity check or threshold evaluation as complete implementation acceptance.

### Historical Improvement

The coordinator or developer periodically runs:

`python3 .codex/session_review.py --days 7 --repo <repository-root> --navigation --context --tooling --recommendations`

Review context growth, repeated reads, overlapping searches, oversized outputs, tooling adoption and repeated tests.

- Do not run historical analysis independently in every agent.
- Treat historical recommendations as investigation candidates, not proof of wasted work.
- Verify findings against current source before updating Beads or tooling.
- Improve existing tools and guidance rather than creating unnecessary new utilities.
- Measure subsequent behaviour before declaring an optimisation successful.
- Evaluate total token consumption, context growth, tool-call counts, output sizes and implementation correctness.
- Do not assume that RTK output savings, context reductions and navigation savings are additive.
- Do not interrupt implementation to optimise tooling without a demonstrated material benefit.

## 4. Agent Coordination and Handoffs

### Delegation

- The coordinator owns the overall plan, work-package dependencies, shared invariants, evidence requirements and final integration.
- Beads is the durable ownership ledger: keep parent issues `in_progress` when coordinating active work, but keep every leaf `open` unless a named person or agent is actively assigned and working it. Claim a leaf when work starts; return stale, abandoned, or unassigned leaves to `open` after checking notes, dependencies, working-tree ownership, and active sessions. Record assignment and handoff evidence in Beads. Do not use an empty `bd ready` result as proof that no independent work exists; inspect the plan's open leaves and dependencies.
- Treat implementation as a dependency graph, not a sequential phase checklist. Delegate substantial, independent, non-conflicting work packages. Continue independent implementation while specialists work; review their output at integration boundaries and do not duplicate their investigations.
- Assign disjoint file/component ownership before parallel edits. Serialize Cargo builds/checks through the named build owner when needed; do not serialize source implementation because of the build queue. Block only on genuine technical dependencies. Track implementation, validation, acceptance and activation dependencies separately; implementation permission does not imply acceptance or deployment approval.
- Prioritize substantive application code and regression tests over additional investigation, documentation or preparation. Preserve financial integrity, risk controls, performance objectives and required independent validation.
- Delegate bounded tasks with explicit scope, source locations, acceptance criteria and relevant evidence references.
- Provide specialists with the relevant work-package requirements rather than the entire master plan when possible.
- Avoid overlapping implementation ownership across agents.
- Maintain two productive specialist assignments whenever independent critical-path work and runtime resources permit.
- Immediately replenish unused specialist capacity after completion, failure, termination or handoff. Restore parallel assignments after compaction or restart.
- Check specialist utilisation at natural execution boundaries, before repeated debugging sequences and approximately every 10 minutes during sustained development. Record genuine blockers to parallel work; do not manufacture unnecessary tasks or repeatedly poll agents.
- Use one build owner for expensive shared Rust builds.
- Treat waiting as a last resort, not the default coordination activity.
- While specialists execute, perform independent critical-path implementation, regression testing, evidence review or integration work within disjoint ownership boundaries.
- After two consecutive waits without material progress, reassess independent work and specialist blockers before waiting again.
- When genuinely blocked, record the dependency and prefer a longer supported wait over repeated short polling calls.
- Do not create unnecessary work merely to avoid waiting.
- Prioritise finishing, integrating, validating and closing existing work packages before opening additional packages.
- Give specialists bounded investigation budgets and explicit completion criteria. Reassess prolonged investigations that produce no new evidence.
- At work-package boundaries, review completion throughput, repeated failures, unnecessary delegation and coordinator waiting. Adjust execution when progress stalls.
- Measure progress through verified acceptance criteria and dependency unlocks, not command counts, code volume or agent activity.
- Keep specialist communications concise. Preserve all mandatory financial, integration and regression acceptance requirements.
- Do not spawn additional agents merely to repeat investigation or review already completed work.
- Verify that required agent capabilities are available before relying on delegation.
- Respect actual agent configuration and runtime limits.

### Named profile and resource policy

- Use the project-scoped named profiles in `.codex/agents/` for delegated work. Give each child one bounded work package, its Beads ID, exact paths/symbols, relevant contracts, acceptance criteria and required evidence; do not pass the full plan by default.
- Keep no more than two child agents active and default to one high-reasoning child at a time. Concurrent high-reasoning children require documented necessity and resource headroom. Do not allow nested delegation from specialist profiles.
- The coordinator profile owns dependency order, shared invariants, build scheduling and integration. Keep architecture, risk and concurrency review on the architect profile.
- Treat per-profile context and compaction thresholds as advisory monitoring indicators only, not execution limits or mandatory handoff triggers. Continue beyond them when productive, prefer handoffs at natural implementation boundaries, and allow native compaction to operate normally.
- Record profile name, requested/effective model and reasoning, parent linkage, context evidence, Beads task and start/end usage counters when available. Mark missing runtime or usage fields as unavailable; do not infer them from configuration or cached-token ratios.

### Handoff Requirements

Each substantial work-package handoff should identify:

- Task and work-package identifier.
- Completed changes and affected files.
- Verified architectural discoveries.
- Tests executed and actual results.
- Evidence and diagnostic report paths.
- Remaining blockers and uncertainties.
- Outstanding acceptance requirements.
- Recommended next action.

Keep handoffs and reports compact. Reference files, symbols, Beads IDs and evidence paths rather than reproducing source, large logs or conversation histories. Measure progress through working functionality, not activity volume.

Use `bd remember` for reusable verified repository knowledge and task records for task-specific progress.

Do not record unverified lexical relationships as architectural facts.

### UI Work Efficiency

- Batch related visual changes and reuse existing shared components.
- Prefer DOM inspection for structural defects; use cropped screenshots when visual inspection is needed.
- Avoid repeated Playwright and screenshot cycles, and do not duplicate visual reviews across agents.

<!-- AGENT-EFFICIENCY-V1 -->

## 5. Agent Efficiency Utilities

Use `scripts/agent/efficiency/` to supplement existing tooling:

| Utility | Purpose |
|---|---|
| `context_watch.py --role ROLE` | Advisory context checks at major task boundaries |
| `symbol_report.py SYMBOL --crate CRATE --limit 5 --brief` | Ranked symbol, caller, type, test and Git-impact investigation |
| `symbol_lookup.py NAME --crate CRATE` | Lightweight structural source extraction |
| `bounded_run.py -- COMMAND` | Bounded command output with retained full logs |
| `tool_catalog.py QUERY` | Discover existing diagnostic capabilities before creating scripts |
| `navigation_candidates.py` | Coordinator reviews historical navigation candidates and records verified discoveries with `bd remember` |
| `budget_dashboard.py --since DATE` | Coordinator monitors implementation token consumption |
| `regression_identity.py` | Identify possible regression evidence reuse |

Do not repeat these checks unnecessarily in every agent.

Treat warnings, rankings and generated mappings as advisory evidence.

The existing efficiency toolkit is the implementation baseline. Do not create replacement utilities or extend their feature sets unless a concrete implementation blocker demonstrates the need.

<!-- END-AGENT-EFFICIENCY-V1 -->

## 6. Implementation Completion

Before declaring a task complete:

- Verify the requested behaviour and relevant acceptance criteria.
- Run appropriate regression checks and inspect their actual results.
- Check patch integrity with `just diff-check`.
- Confirm that unrelated working-tree changes have been preserved.
- Record evidence paths, remaining uncertainties and blockers.
- Persist verified reusable navigation discoveries using `bd remember`.
- Provide a concise implementation summary.
- Stop once the requested scope is complete.

Do not continue into unrelated refactoring, additional diagnostics, speculative improvements or tooling development without justification.

## Repeated failure and debugging escalation

- Use scripts/agent/efficiency/bounded_run.py for expensive
  integration tests and repeated failing commands.
- Treat DEBUGGING REVIEW REQUIRED as a mandatory diagnostic
  checkpoint, not a reason to abandon the task.
- After three equivalent failures, stop blind edit/test cycles.
  Identify the failing invariant, expected versus actual state,
  responsible subsystem and evidence supporting the next change.
- Count equivalent test invocations across command variations.
  Changing command flags does not reset the debugging threshold.
- Prefer focused subsystem tests and targeted instrumentation
  before rerunning expensive composed integration tests.
- After five unsuccessful attempts, checkpoint the evidence
  and reassess the approach with the coordinator.
- Preserve full logs on disk; read only relevant failure sections.
- Record confirmed root causes and reusable diagnostic knowledge
  using bd remember.
- Do not weaken assertions, bypass acceptance gates, fabricate
  evidence or increase timeouts merely to obtain passing tests.
- Resume full integration testing once the underlying issue
  has been addressed. Mandatory acceptance tests remain required.

### Context efficiency checkpoints

- Run the incremental context monitor at work-package boundaries,
  before substantial delegation and after repeated debugging failures:

  `python3 scripts/agent/efficiency/context_watch.py --limit 5`

- Use --session SESSION_ID when the current session ID is known.
- Review COMPACT_RECOMMENDED and HANDOFF_RECOMMENDED indicators.
- When substantially above the role target, assess whether a concise
  checkpoint and fresh session would reduce further reasoning costs.
- Before handing off, record the Beads ID, changed files, confirmed
  findings, test evidence, unresolved issue and exact next action.
- Give fresh specialists only the relevant checkpoint and contracts.
- Do not reload previous transcripts or the entire master plan.
- Do not poll context after every command.
- Context thresholds remain advisory; preserve productive work
  and all mandatory acceptance requirements.


## Integration Failure Diagnostics

- Prefer bounded execution for targeted integration-test debugging.
- Inspect automatic failure diagnostics before rerunning.
- Use `just failures <log>` for structured assertion evidence.
- Compare consecutive failures before attempting another fix.
- After three recurring failures, inspect the failing invariant
  and subsystem boundary before rerunning.
- After five recurring failures, escalate to the coordinator.
- Unchanged assertion operands do not prove an unchanged root cause.
- Preserve full logs and original exit codes.
- Never substitute diagnostic evidence for mandatory acceptance gates.
- Validate diagnostic tooling changes with:
  `python3 scripts/agent/efficiency/test_failure_history.py -v`.

### Beads ownership and reassignment

- The coordinator is authoritative for task ownership and delegation.
- Always use --force when reassigning issues held by our own Beads identity.
- Automatically retry ownership-related update failures with --force.
- Do not stop or request user intervention for internal ownership conflicts.
- Do not force claims belonging to unrelated external users.
- Ensure another active specialist is not concurrently implementing the same task.
- Stale claims from completed, restarted or terminated agents must not block progress.
- Preserve all issue dependencies and acceptance criteria.

### Coordinator mission continuity

After every context compaction, session restart or handoff:

1. Recover the current user-authorised mission.
2. Read the active plan and its objective acceptance criteria.
3. Refresh Beads status and the critical dependency chain.
4. Identify the highest-priority unfinished engineering objective.
5. Confirm current specialist assignments support that objective.
6. Resume critical-path implementation, not merely the most recent task.

Before context compaction or handoff, persist:
- Current overarching mission and scope.
- Objective-level acceptance status and supporting evidence.
- Outstanding critical-path dependencies.
- Active specialist assignments.
- Next highest-priority engineering action.
- Explicit exclusions and user constraints.

Do not optimise for issue closure count.
Do not allow recent peripheral tasks to supersede the mission.
Do not expand scope without user authorisation.
Prioritise work that unlocks downstream objectives.
Preserve all existing acceptance and safety gates.




## Development efficiency review

- Run `just agent-efficiency 1` approximately hourly during sustained autonomous development, or when progress materially stalls.
- Review coordinator waiting, repeated command failures, reasoning time, context compaction and completed work packages together.
- Treat waiting above 10% of recorded coordinator activity as a review trigger, not a hard limit.
- When a command repeatedly fails, apply the existing failure escalation rules before retrying. Identify changed evidence, hypotheses or implementation.
- Compare verified work-package closures and dependency unlocks against elapsed time.
- Prefer completing existing critical-path work over starting additional investigations.
- Do not optimise command counts, token counts or issue closures at the expense of engineering correctness.
- Keep efficiency reviews brief and actionable. Do not repeatedly run diagnostics without a material change.
- Never weaken financial correctness, integration, regression or acceptance gates to improve measured throughput.
