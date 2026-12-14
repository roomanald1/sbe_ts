#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
docker compose -p sbe-system -f system/compose.yml --profile scout-workers stop "$@"
echo "System stopped."
