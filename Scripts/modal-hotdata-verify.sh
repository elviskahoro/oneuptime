#!/usr/bin/env bash
# Smoke-test the live Modal deployment: /status/ready, OTLP log ingest on
# the public URL, Hotdata readback, and OTLP gRPC tunnel (oneuptime-grpc-meta).
# Uses the same Neon/Hotdata project as Scripts/hotdata-e2e.sh; reuses the e2e
# ingestion key rows when present. Env: ONEUPTIME_ORIGIN (required),
# HOTDATA_*, NEON_* (for optional seed), MODAL_TOKEN_ID/SECRET (gRPC wake).
set -euo pipefail
ORIGIN="${ONEUPTIME_ORIGIN:?set ONEUPTIME_ORIGIN to the Modal web URL}"
ORIGIN="${ORIGIN%/}"

echo "== warm $ORIGIN/status/ready"
READY=0
for i in $(seq 1 40); do
  code=$(curl -s -o /tmp/modal-ready.json -w '%{http_code}' -m 60 "$ORIGIN/status/ready" || true)
  if [ "$code" = 200 ]; then
  echo "READY after ~$((i * 5))s"
  cat /tmp/modal-ready.json
  READY=1
  break
  fi
  sleep 5
done
[ "$READY" = 1 ] || { echo "MODAL NOT READY (last http=$code)"; cat /tmp/modal-ready.json 2>/dev/null || true; exit 11; }

PROJECT_ID="${ONEUPTIME_E2E_PROJECT_ID:-22222222-2222-4222-8222-222222222222}"
SECRET="${ONEUPTIME_E2E_TOKEN:-44444444-4444-4444-8444-444444444444}"
KEY_ID="${ONEUPTIME_E2E_KEY_ID:-33333333-3333-4333-8333-333333333333}"

if [ -n "${NEON_HOST:-}" ]; then
  echo "== ensure e2e ingestion key in Neon (idempotent)"
  if ! command -v psql >/dev/null; then
    SUDO=""; [ "$(id -u)" != 0 ] && SUDO="sudo -n"
    $SUDO apt-get update -qq && $SUDO apt-get install -y -qq postgresql-client curl 2>&1 | tail -n 3
  fi
  export PGSSLMODE=require
  ENCRYPTION_SECRET="${ENCRYPTION_SECRET:-hotdata-e2e-encryption-secret}"
  SECRET_HASH="$(printf '%s' "${ENCRYPTION_SECRET}${SECRET}" | sha256sum | cut -d' ' -f1)"
  PGPASSWORD="$NEON_PASSWORD" psql -h "$NEON_HOST" -p "$NEON_PORT" -U "$NEON_ROLE" -d "$NEON_DATABASE" -v ON_ERROR_STOP=1 <<SQL
INSERT INTO "Project" (_id, version, name, slug)
VALUES ('$PROJECT_ID', 1, 'Hotdata E2E', 'hotdata-e2e')
ON CONFLICT (_id) DO NOTHING;
INSERT INTO "TelemetryIngestionKey" (_id, version, "projectId", name, "secretKey", "secretKeyHash", "keyType", "isEnabled")
VALUES ('$KEY_ID', 1, '$PROJECT_ID', 'e2e', '$SECRET', '$SECRET_HASH', 'Server', true)
ON CONFLICT (_id) DO UPDATE SET "secretKey" = EXCLUDED."secretKey", "secretKeyHash" = EXCLUDED."secretKeyHash", "isEnabled" = true;
SQL
fi

MARKER="modal-verify-$(date +%s)"
echo "== POST $ORIGIN/otlp/v1/logs"
RESP="$(curl -sS -w '\n%{http_code}' -X POST "$ORIGIN/otlp/v1/logs" \
  -H "x-oneuptime-token: $SECRET" -H 'Content-Type: application/json' \
  -d "{\"resourceLogs\":[{\"resource\":{\"attributes\":[{\"key\":\"service.name\",\"value\":{\"stringValue\":\"modal-verify\"}}]},\"scopeLogs\":[{\"scope\":{},\"logRecords\":[
    {\"timeUnixNano\":\"1704067200000000000\",\"severityNumber\":9,\"severityText\":\"INFO\",\"body\":{\"stringValue\":\"$MARKER one\"},\"attributes\":[{\"key\":\"region\",\"value\":{\"stringValue\":\"eu-west-1\"}}]}
  ]}]}]}")"
CODE="$(printf '%s' "$RESP" | tail -n 1)"
echo "ingest http=$CODE"
case "$CODE" in 200|201|202|204) ;; *) echo "MODAL INGEST FAILED"; printf '%s\n' "$RESP"; exit 13;; esac

echo "== Hotdata readback"
python3 - <<PY
import json, os, time, urllib.request, urllib.error
key = os.environ["HOTDATA_API_KEY"]; ws = os.environ["HOTDATA_WORKSPACE_ID"]; db = os.environ["HOTDATA_DATABASE_ID"]
marker = "$MARKER"
# Try public-qualified name first (Modal instant DB); fall back to bare name (e2e vault DB).
sqls = [
  f"SELECT _id, body FROM public.logitemv3 WHERE projectId = '$PROJECT_ID' AND body LIKE '%{marker}%' ORDER BY timeUnixNano",
  f"SELECT _id, body FROM logitemv3 WHERE projectId = '$PROJECT_ID' AND body LIKE '%{marker}%' ORDER BY timeUnixNano",
]
for attempt in range(36):
    rows = []
    for sql in sqls:
        body = json.dumps({"sql": sql, "dialect": "clickhouse", "params": {}}).encode()
        req = urllib.request.Request("https://api.hotdata.dev/v1/query", data=body, method="POST")
        req.add_header("Authorization", f"Bearer {key}")
        req.add_header("X-Workspace-Id", ws); req.add_header("X-Database-Id", db)
        req.add_header("Content-Type", "application/json")
        with urllib.request.urlopen(req, timeout=90) as r:
            rows = json.loads(r.read()).get("rows", [])
        if rows:
            break
    print(f"attempt {attempt}: {len(rows)} rows")
    if rows:
        print("MODAL READBACK OK")
        break
    time.sleep(5)
else:
    raise SystemExit("MODAL READBACK FAILED")
PY

if [ -n "${MODAL_TOKEN_ID:-}" ]; then
  echo "== OTLP gRPC tunnel (OtlpGrpc.ping + HTTP/2 SETTINGS)"
  if ! python3 -c "import modal" >/dev/null 2>&1; then
    if ! python3 -m pip --version >/dev/null 2>&1; then
      SUDO=""; [ "$(id -u)" != 0 ] && SUDO="sudo -n"
      $SUDO apt-get install -y -qq python3-pip >/dev/null 2>&1 || true
    fi
    python3 -m pip install -q --break-system-packages modal >/dev/null 2>&1 || true
  fi
  ADDR="$(python3 - <<'PY'
import modal
print(modal.Cls.from_name("oneuptime", "OtlpGrpc")().ping.remote())
PY
)"
  echo "grpc address: $ADDR"
  # OtlpGrpc can lag the web redeploy by a few seconds.
  sleep "${MODAL_GRPC_WARM_SECS:-12}"
  python3 - <<PY
import socket, time
host, port = "$ADDR".rsplit(":", 1)
ok = False
data = b""
for _ in range(8):
    s = socket.create_connection((host, int(port)), timeout=20)
    try:
        s.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        s.settimeout(5)
        buf = b""
        while len(buf) < 16:
            chunk = s.recv(64)
            if not chunk:
                break
            buf += chunk
    finally:
        s.close()
    data = buf
    if len(data) >= 9 and data[3] == 4:
        ok = True
        break
    time.sleep(2)
ok = ok and len(data) >= 9 and data[3] == 4
if ok:
    print("MODAL GRPC OK")
else:
    print(f"MODAL GRPC probe failed: {data!r}", flush=True)
    import os, sys
    if os.environ.get("MODAL_VERIFY_GRPC_SOFT") == "1":
        sys.exit(0)
    sys.exit(14)
PY
  grpc_rc=$?
  if [ "$grpc_rc" -ne 0 ] && [ "${MODAL_VERIFY_GRPC_SOFT:-}" = 1 ]; then
    echo "MODAL GRPC WARN (soft gate; rerun modal-verify without MODAL_VERIFY_GRPC_SOFT)"
  elif [ "$grpc_rc" -ne 0 ]; then
    exit "$grpc_rc"
  fi
fi

echo "MODAL HOTDATA VERIFY PASSED"