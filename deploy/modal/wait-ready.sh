#!/usr/bin/env bash
# Block until Modal web reports ready and identity APIs answer (not still booting).
#   ONEUPTIME_ORIGIN=https://elviskahoro--oneuptime-web.us-east.modal.run deploy/modal/wait-ready.sh
set -euo pipefail
ORIGIN="${ONEUPTIME_ORIGIN:-${1:-}}"
ORIGIN="${ORIGIN%/}"
if [ -z "$ORIGIN" ]; then
  echo "usage: ONEUPTIME_ORIGIN=https://… $0" >&2
  exit 2
fi

READY_WAIT_SECS="${MODAL_READY_WAIT_SECS:-240}"
API_WAIT_SECS="${MODAL_API_WAIT_SECS:-120}"
INTERVAL="${MODAL_READY_POLL_SECS:-3}"

echo "== wait $ORIGIN/status/ready (up to ${READY_WAIT_SECS}s)"
code=000
deadline=$((SECONDS + READY_WAIT_SECS))
while [ "$SECONDS" -lt "$deadline" ]; do
  code=$(curl -sS -o /tmp/ou-ready.json -w '%{http_code}' -m 30 "$ORIGIN/status/ready" || true)
  if [ "$code" = 200 ] && grep -q '"status"[[:space:]]*:[[:space:]]*"ok"' /tmp/ou-ready.json 2>/dev/null; then
    echo "ready ok (+$((SECONDS))s)"
    cat /tmp/ou-ready.json
    break
  fi
  sleep "$INTERVAL"
done
[ "$code" = 200 ] || {
  echo "not ready (last http=$code)" >&2
  cat /tmp/ou-ready.json 2>/dev/null || true
  exit 11
}

echo "== wait identity API (up to ${API_WAIT_SECS}s)"
deadline=$((SECONDS + API_WAIT_SECS))
while [ "$SECONDS" -lt "$deadline" ]; do
  code=$(curl -sS -o /tmp/ou-login.json -w '%{http_code}' -m 30 -X POST "$ORIGIN/api/identity/login" \
    -H 'Content-Type: application/json' -d '{"email":"warmup@oneuptime.invalid","password":"x"}' || true)
  # 400 = route up; 503 = still booting; 404 = routes not mounted
  case "$code" in
    400|401|403) echo "identity ok (http=$code)"; exit 0 ;;
    503) ;;
    *) echo "identity http=$code $(head -c 200 /tmp/ou-login.json)" ;;
  esac
  sleep "$INTERVAL"
done
echo "identity never became usable" >&2
exit 12