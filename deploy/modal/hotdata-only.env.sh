#!/usr/bin/env bash
# Modal always uses Hotdata for analytics (never native ClickHouse). Source from deploy scripts.
# Strips accidental CLICKHOUSE_* host settings from the environment before modal secret create.
set -euo pipefail

if [[ -n "${CLICKHOUSE_BACKEND:-}" && "${CLICKHOUSE_BACKEND}" != hotdata ]]; then
  echo "deploy/modal: CLICKHOUSE_BACKEND must be 'hotdata' (got '${CLICKHOUSE_BACKEND}')" >&2
  exit 1
fi

export CLICKHOUSE_BACKEND=hotdata
export CLICKHOUSE_CONNECT_NON_FATAL=true
export TELEMETRY_WRITER_URL=
export HTTP_PROTOCOL=https

# Do not point the binary at a real ClickHouse server on Modal.
for var in \
  CLICKHOUSE_HOST CLICKHOUSE_PORT CLICKHOUSE_USER CLICKHOUSE_PASSWORD CLICKHOUSE_DATABASE \
  CLICKHOUSE_CLUSTER_NAME CLICKHOUSE_URL CLICKHOUSE_READ_HOST CLICKHOUSE_READ_PORT \
  CLICKHOUSE_READ_USER CLICKHOUSE_READ_USERNAME CLICKHOUSE_READ_PASSWORD; do
  unset -v "$var" 2>/dev/null || true
done