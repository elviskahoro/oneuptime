#!/usr/bin/env bash
# Create/refresh Modal secret `oneuptime` from env (used by .rwx/modal-secret-sync.yml).
set -euo pipefail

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

: "${ENCRYPTION_SECRET:=hotdata-e2e-encryption-secret}"
: "${ONEUPTIME_SECRET:=hotdata-e2e-oneuptime-secret}"

modal secret create oneuptime \
  DATABASE_HOST="$DATABASE_HOST" \
  DATABASE_PORT="${DATABASE_PORT:-5432}" \
  DATABASE_USERNAME="$DATABASE_USERNAME" \
  DATABASE_PASSWORD="$DATABASE_PASSWORD" \
  DATABASE_NAME="$DATABASE_NAME" \
  DATABASE_SSL_ENABLED="${DATABASE_SSL_ENABLED:-true}" \
  DATABASE_SSL_REJECT_UNAUTHORIZED="${DATABASE_SSL_REJECT_UNAUTHORIZED:-false}" \
  HOTDATA_API_KEY="$HOTDATA_API_KEY" \
  HOTDATA_WORKSPACE_ID="$HOTDATA_WORKSPACE_ID" \
  HOTDATA_DATABASE_ID="$HOTDATA_DATABASE_ID" \
  CLICKHOUSE_BACKEND=hotdata \
  ENCRYPTION_SECRET="$ENCRYPTION_SECRET" \
  ONEUPTIME_SECRET="$ONEUPTIME_SECRET" \
  TELEMETRY_WRITER_URL= \
  --force
echo "Modal secret oneuptime updated."