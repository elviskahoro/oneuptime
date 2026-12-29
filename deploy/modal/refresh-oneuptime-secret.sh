#!/usr/bin/env bash
# Write Modal secret `oneuptime` from DATABASE_* / HOTDATA_* in env (RWX vault or export-vault-env).
set -euo pipefail

modal_dir="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=hotdata-only.env.sh
source "$modal_dir/hotdata-only.env.sh"

repo_root="$(cd "$modal_dir/../.." && pwd)"
if [[ -f "$repo_root/Scripts/resolve-oneuptime-runtime-secrets.sh" ]]; then
  # shellcheck source=/dev/null
  source "$repo_root/Scripts/resolve-oneuptime-runtime-secrets.sh" || true
fi

if [[ -z "${DATABASE_HOST:-}" || -z "${HOTDATA_API_KEY:-}" ]]; then
  echo "refresh-oneuptime-secret: skip (need DATABASE_HOST and HOTDATA_API_KEY)" >&2
  exit 0
fi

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
  TELEMETRY_WRITER_URL=
  RUN_DATABASE_MIGRATIONS_ON_BOOT=false
  CLICKHOUSE_CONNECT_NON_FATAL=true
  APP_ROLE=all
  HTTP_PROTOCOL=https
  DATABASE_CONNECTION_TIMEOUT_MS="${DATABASE_CONNECTION_TIMEOUT_MS:-30000}"
)
if [[ -n "${ENCRYPTION_SECRET:-}" ]]; then
  secret_args+=(ENCRYPTION_SECRET="$ENCRYPTION_SECRET")
fi
if [[ -n "${ONEUPTIME_SECRET:-}" ]]; then
  secret_args+=(ONEUPTIME_SECRET="$ONEUPTIME_SECRET")
fi
modal secret create oneuptime "${secret_args[@]}" --force >/dev/null
echo "Modal secret oneuptime refreshed (HTTP_PROTOCOL, DATABASE_CONNECTION_TIMEOUT_MS)."