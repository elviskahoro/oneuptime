#!/usr/bin/env bash
# Map RWX oneuptime-modal vault NEON_* / HOTDATA_* into DATABASE_* for deploy.sh.
set -euo pipefail
if [[ -n "${NEON_HOST:-}" ]]; then
  export DATABASE_HOST="$NEON_HOST"
  export DATABASE_PORT="${NEON_PORT:-5432}"
  export DATABASE_USERNAME="${NEON_ROLE:?NEON_ROLE}"
  export DATABASE_PASSWORD="${NEON_PASSWORD:?NEON_PASSWORD}"
  export DATABASE_NAME="${NEON_DATABASE:?NEON_DATABASE}"
fi