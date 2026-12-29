#!/usr/bin/env bash
# Create/refresh Modal secret `oneuptime` from env (used by .rwx/modal-secret-sync.yml).
set -euo pipefail

modal_dir="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=hotdata-only.env.sh
source "$modal_dir/hotdata-only.env.sh"

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
if [[ -f "$repo_root/Scripts/resolve-oneuptime-runtime-secrets.sh" ]]; then
  # shellcheck source=/dev/null
  source "$repo_root/Scripts/resolve-oneuptime-runtime-secrets.sh" || true
fi

: "${DATABASE_HOST:?DATABASE_HOST}"
: "${DATABASE_USERNAME:?DATABASE_USERNAME}"
: "${DATABASE_PASSWORD:?DATABASE_PASSWORD}"
: "${DATABASE_NAME:?DATABASE_NAME}"
: "${HOTDATA_API_KEY:?HOTDATA_API_KEY}"
: "${HOTDATA_WORKSPACE_ID:?HOTDATA_WORKSPACE_ID}"
: "${HOTDATA_DATABASE_ID:?HOTDATA_DATABASE_ID}"

# Do not invent encryption secrets (same rule as deploy.sh).

secret_args=(
  DATABASE_HOST="$DATABASE_HOST"
  DATABASE_PORT="${DATABASE_PORT:-5432}"
  DATABASE_USERNAME="$DATABASE_USERNAME"
  DATABASE_PASSWORD="$DATABASE_PASSWORD"
  DATABASE_NAME="$DATABASE_NAME"
  DATABASE_SSL_ENABLED="${DATABASE_SSL_ENABLED:-true}"
  DATABASE_SSL_REJECT_UNAUTHORIZED="${DATABASE_SSL_REJECT_UNAUTHORIZED:-false}"
  HOTDATA_API_KEY="$HOTDATA_API_KEY"
  HOTDATA_WORKSPACE_ID="$HOTDATA_WORKSPACE_ID"
  HOTDATA_DATABASE_ID="$HOTDATA_DATABASE_ID"
  CLICKHOUSE_BACKEND=hotdata
  CLICKHOUSE_CONNECT_NON_FATAL=true
  TELEMETRY_WRITER_URL=
  RUN_DATABASE_MIGRATIONS_ON_BOOT=false
  APP_ROLE=all
  HTTP_PROTOCOL=https
  DATABASE_CONNECTION_TIMEOUT_MS=30000
)
if [[ -n "${ENCRYPTION_SECRET:-}" ]]; then
  secret_args+=(ENCRYPTION_SECRET="$ENCRYPTION_SECRET")
fi
if [[ -n "${ONEUPTIME_SECRET:-}" ]]; then
  secret_args+=(ONEUPTIME_SECRET="$ONEUPTIME_SECRET")
fi
modal secret create oneuptime "${secret_args[@]}" --force
echo "Modal secret oneuptime updated."