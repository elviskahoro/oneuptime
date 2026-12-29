#!/usr/bin/env bash
# Neon preflight for OneUptime Modal: requires neon CLI + NEON_API_KEY (or neon profile).
set -euo pipefail

if ! command -v neon >/dev/null; then
  echo "install: npm i -g neon@latest" >&2
  exit 1
fi

export NEON_PROFILE="${NEON_PROFILE:-agent}"
neon_projects() {
  if [[ -n "${NEON_API_KEY:-}" ]]; then
    neon projects list --api-key "$NEON_API_KEY" "$@"
  else
    neon projects list --profile "${NEON_PROFILE}" "$@"
  fi
}

if [[ -z "${NEON_API_KEY:-}" ]] && ! neon profile list 2>/dev/null | grep -q "${NEON_PROFILE}"; then
  echo "Set NEON_API_KEY or run: neon login --profile ${NEON_PROFILE}" >&2
  exit 1
fi

echo "== neon projects =="
neon_projects

host="${DATABASE_HOST:-${NEON_HOST:-}}"
if [[ -n "$host" ]]; then
  echo "== tcp/tls $host:5432 =="
  python3 - "$host" <<'PY'
import socket, ssl, sys
host = sys.argv[1]
port = 5432
s = socket.create_connection((host, port), timeout=10)
ctx = ssl.create_default_context()
ss = ctx.wrap_socket(s, server_hostname=host)
print("ok", host, ss.version())
ss.close()
PY
fi

echo "== modal origin =="
origin="${ONEUPTIME_ORIGIN:-https://elviskahoro--oneuptime-web.us-east.modal.run}"
curl -fsS "$origin/status/ready"
echo
curl -fsS -o /dev/null -w "home_http=%{http_code}\n" "$origin/"