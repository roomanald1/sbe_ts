# Rebuild and restart selected system services without restarting dependencies.
rebuild +services:
    #!/usr/bin/env bash
    set -euo pipefail
    export SOURCE_REVISION="$(git rev-parse HEAD)"
    if [[ -n "$(git status --porcelain)" ]]; then SOURCE_DIRTY=true; else SOURCE_DIRTY=false; fi
    export SOURCE_DIRTY
    export SOURCE_BUILT_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    compose_args=(-p sbe-system -f system/compose.yml --profile scout-workers)
    services=({{services}})
    compose_json="$(docker compose "${compose_args[@]}" config --format json)" 
    build_output="$(printf '%s' "$compose_json" | python3 rebuild-service-fingerprints.py build-once - "${services[@]}")"
    build_services=()
    if [[ -n "$build_output" ]]; then mapfile -t build_services <<< "$build_output"; fi
    if ((${#build_services[@]} > 0)); then
      docker compose --progress quiet "${compose_args[@]}" build "${build_services[@]}"
    fi
    docker compose "${compose_args[@]}" up -d --no-build --force-recreate --no-deps "${services[@]}"

# Rebuild all 18 Scout worker services.
rebuild-scouts:
    #!/usr/bin/env bash
    set -euo pipefail
    export SOURCE_REVISION="$(git rev-parse HEAD)"
    if [[ -n "$(git status --porcelain)" ]]; then SOURCE_DIRTY=true; else SOURCE_DIRTY=false; fi
    export SOURCE_DIRTY
    export SOURCE_BUILT_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    mapfile -t services < <(docker compose -p sbe-system -f system/compose.yml --profile scout-workers config --services | grep '^strategy-scout-')
    if (( ${#services[@]} == 0 )); then
      echo "No Scout worker services found in system/compose.yml" >&2
      exit 1
    fi
    compose_args=(-p sbe-system -f system/compose.yml --profile scout-workers)
    compose_json="$(docker compose "${compose_args[@]}" config --format json)"
    build_output="$(printf '%s' "$compose_json" | python3 rebuild-service-fingerprints.py build-once - "${services[@]}")"
    build_services=()
    if [[ -n "$build_output" ]]; then mapfile -t build_services <<< "$build_output"; fi
    if ((${#build_services[@]} > 0)); then
      docker compose --progress quiet "${compose_args[@]}" build "${build_services[@]}"
    fi
    docker compose "${compose_args[@]}" up -d --no-build --force-recreate --no-deps "${services[@]}"

# Rebuild only the system Compose project.
rebuild-services:
    ./rebuild-services.sh

# Rebuild only services whose build inputs differ from the last recorded deployment.
rebuild-changed-services:
    ./rebuild-changed-services.sh

# Preflight or execute a recoverable paper-account reset, for example:
# just paper-reset-account 10000
# just paper-reset-account 10000 true
paper-reset-account balance execute="false":
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{execute}}" in
      false) python3 scripts/local/paper_account_reset.py --initial-balance-usd "{{balance}}" ;;
      true) python3 scripts/local/paper_account_reset.py --initial-balance-usd "{{balance}}" --execute ;;
      *) echo "execute must be true or false" >&2; exit 2 ;;
    esac

# Preflight or execute a recoverable standalone Learning reset.
# just learning-reset
# just learning-reset true
learning-reset execute="false":
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{execute}}" in
      false) python3 scripts/local/learning_reset.py ;;
      true) python3 scripts/local/learning_reset.py --execute ;;
      *) echo "execute must be true or false" >&2; exit 2 ;;
    esac

# Rebuild infrastructure first, then every system service.
rebuild-all:
    ./rebuild-all.sh

# Start system services and infrastructure.
start-all:
    ./start-all.sh

# Stop system services and infrastructure.
stop-all:
    ./stop-all.sh

# Format a Rust crate, for example: just fmt strategy.
fmt crate:
    cargo fmt --manifest-path src/rust/{{crate}}/Cargo.toml

# Check a Rust crate, for example: just check auto_trader.
check crate:
    cargo check --manifest-path src/rust/{{crate}}/Cargo.toml

# Test a Rust crate, optionally with Cargo test filters.
test crate *args:
    cargo test --manifest-path src/rust/{{crate}}/Cargo.toml {{args}}

# Format all Rust crates frequently edited in this workspace.
fmt-rust:
    just fmt auto_trader
    just fmt insights
    just fmt learning
    just fmt strategy

# Run the React app TypeScript typecheck.
typecheck:
    ./nx typecheck react-app

# Verify that the current diff has no whitespace errors.
diff-check:
    git diff --check

# Agent efficiency shortcuts

# Find a symbol definition and callers.
symbol crate name:
    python3 scripts/agent/efficiency/symbol_lookup.py {{name}} --crate {{crate}} --definition --callers

# Detailed symbol, dependency and test investigation.
symbol-report crate name:
    python3 scripts/agent/efficiency/symbol_report.py {{name}} --crate {{crate}} --limit 5 --brief

# Identify relevant tests.
affected term:
    python3 scripts/local/affected_tests.py --term {{term}} --limit 10

# Analyse an existing test failure log.
failures log:
    python3 scripts/local/test_failures.py --log "{{log}}"

# Review recent agent context sizes.
context *args:
    python3 scripts/agent/efficiency/context_watch.py {{args}}

# Discover existing diagnostic utilities.
tools +query:
    python3 scripts/agent/efficiency/tool_catalog.py {{query}} --limit 5

# Execute a command with bounded output and failure tracking.
bounded +cmd:
    python3 scripts/agent/efficiency/bounded_run.py -- {{cmd}}

# Refresh incremental agent telemetry.
agent-index:
    python3 scripts/agent/rollout_index.py --hours 24

# Review development throughput and coordination overhead.
agent-efficiency hours="4":
    python3 scripts/agent/rollout_index.py --hours 24 --files 1000
    python3 scripts/agent/efficiency/development_report.py --hours {{hours}}

# Unified SBE diagnostics
diagnose *args:
    python3 -u scripts/diagnostics/diagnose.py {{args}}

# Read-only status of Codex agents, Beads and repository activity.
agent-status filter="":
    @bash scripts/agent-status.sh "{{ filter }}" > /tmp/sbe-agent-status.txt 2>&1; result=$?; cat /tmp/sbe-agent-status.txt; if command -v clip.exe >/dev/null 2>&1; then timeout 3s clip.exe < /tmp/sbe-agent-status.txt || true; fi; exit $result

# Continuously monitor agent progress (refresh every 30 seconds).
agent-watch filter="":
    watch -n 30 -c 'just agent-status "{{filter}}"'

# Read-only evidence-based progress dashboard
agent-progress *ARGS:
    python3 -u scripts/agent-progress.py {{ARGS}}

# Read-only summary with inferred and confirmed progress bars.
agent-dashboard *ARGS:
    python3 -u scripts/agent-dashboard.py {{ARGS}}

# Interactive, read-only agent monitor.
agent-ui *ARGS:
    .agent-ui-venv/bin/python scripts/agent-ui.py {{ARGS}}
