#!/usr/bin/env bash
# Full-stack Hotdata e2e for RWX: build the server, boot it with
# CLICKHOUSE_BACKEND=hotdata against Neon Postgres and modal-redis
# (python/modal-redis in bristol-ventures), seed a project + ingestion
# key, POST real OTLP logs/metrics/traces through the production ingest
# path, and read them back from Hotdata. HOTDATA_*/NEON_*/MODAL_REDIS_* come from the
# RWX vault (see .rwx/hotdata-e2e.yml). Prints READBACK OK on success.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
echo "== head $(git rev-parse --short HEAD)"

echo "== packages (psql client only; Postgres is Neon, Valkey is modal-redis)"
if ! command -v psql >/dev/null; then
  SUDO=""; [ "$(id -u)" != "0" ] && SUDO="sudo -n"
  $SUDO apt-get update -qq && $SUDO apt-get install -y -qq postgresql-client curl 2>&1 | tail -n 5
fi
export PGSSLMODE=require
if ! command -v cargo >/dev/null; then
  echo "== rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable >/tmp/rustup.log 2>&1
  export PATH="$HOME/.cargo/bin:$PATH"
fi
cargo --version

echo "== neon reachability"
PGPASSWORD="$NEON_PASSWORD" psql -h "$NEON_HOST" -p "$NEON_PORT" -U "$NEON_ROLE" -d "$NEON_DATABASE" -tAc "SELECT 1" | grep -q 1 || { echo "NEON UNREACHABLE"; exit 12; }
echo "neon ok"

echo "== wake modal-redis (tunnel address rotates; vault copy goes stale)"
# The Redis tunnel host:port changes on every restart, so resolve it live:
# ping the deployed Redis class (cold-starts it, re-publishes the address).
if [ -n "${MODAL_TOKEN_ID:-}" ]; then
  if ! python3 -m pip --version >/dev/null 2>&1; then
    $SUDO apt-get install -y -qq python3-pip >/dev/null 2>&1 || true
  fi
  python3 -m pip install -q --break-system-packages modal >/dev/null 2>&1 || true
  read -r MODAL_REDIS_HOST MODAL_REDIS_PORT <<<"$(python3 - <<'PY'
import modal
addr = modal.Cls.from_name("modal-redis", "Redis")().ping.remote()
host, _, port = addr.rpartition(":")
print(host, port)
PY
)"
  export MODAL_REDIS_HOST MODAL_REDIS_PORT
  echo "modal-redis resolved: $MODAL_REDIS_HOST:$MODAL_REDIS_PORT"
fi

echo "== modal-redis reachability (RESP PING)"
python3 - <<PY
import socket
s = socket.create_connection(("$MODAL_REDIS_HOST", int("$MODAL_REDIS_PORT")), timeout=20)
s.sendall(b"*1\r\n\$4\r\nPING\r\n")
reply = s.recv(200)
print("modal-redis ping:", reply)
assert b"PONG" in reply
PY

echo "== build oneuptime binary"
cd rust
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build -p oneuptime 2>&1 | tail -n 5
BIN="$PWD/target/debug/oneuptime"
ls -la "$BIN"
cd "$(git rev-parse --show-toplevel)"

echo "== boot server (hotdata backend)"
export DATABASE_HOST="$NEON_HOST" DATABASE_PORT="$NEON_PORT" DATABASE_USERNAME="$NEON_ROLE" \
  DATABASE_PASSWORD="$NEON_PASSWORD" DATABASE_NAME="$NEON_DATABASE" \
  DATABASE_SSL_ENABLED=true DATABASE_SSL_REJECT_UNAUTHORIZED=false \
  VALKEY_HOST="$MODAL_REDIS_HOST" VALKEY_PORT="$MODAL_REDIS_PORT" VALKEY_USERNAME= VALKEY_PASSWORD= \
  CLICKHOUSE_BACKEND=hotdata APP_PORT=3002 PORT=3002 \
  ENCRYPTION_SECRET="hotdata-e2e-encryption-secret"
setsid "$BIN" >/tmp/oneuptime.log 2>&1 < /dev/null &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null || true' EXIT
READY=0
for i in $(seq 1 120); do
  if curl -fsS http://127.0.0.1:3002/status/ready >/dev/null 2>&1; then
    echo "READY after ~$((i*2))s"; READY=1; break
  fi
  sleep 2
done
if [ "$READY" != 1 ]; then echo "NOT READY; log tail:"; tail -n 100 /tmp/oneuptime.log; exit 11; fi
grep -iE "hotdata|schema sync" /tmp/oneuptime.log | tail -n 10 || true

echo "== seed project + ingestion key"
PROJECT_ID="22222222-2222-4222-8222-222222222222"
KEY_ID="33333333-3333-4333-8333-333333333333"
# Presented keys must be UUID-shaped: ou-telemetry's resolve() refuses any
# token that is not a UUID before it ever queries.
SECRET="44444444-4444-4444-8444-444444444444"
# A presented key is found by secretKeyHash = hex(sha256(ENCRYPTION_SECRET + key))
# (ou-telemetry ingestion_keys), so seed the hash the server will compute.
SECRET_HASH="$(printf '%s' "${ENCRYPTION_SECRET}${SECRET}" | sha256sum | cut -d' ' -f1)"
PGPASSWORD="$NEON_PASSWORD" psql -h "$NEON_HOST" -p "$NEON_PORT" -U "$NEON_ROLE" -d "$NEON_DATABASE" -v ON_ERROR_STOP=1 <<SQL
INSERT INTO "Project" (_id, version, name, slug)
VALUES ('$PROJECT_ID', 1, 'Hotdata E2E', 'hotdata-e2e')
ON CONFLICT (_id) DO NOTHING;
INSERT INTO "TelemetryIngestionKey" (_id, version, "projectId", name, "secretKey", "secretKeyHash", "keyType", "isEnabled")
VALUES ('$KEY_ID', 1, '$PROJECT_ID', 'e2e', '$SECRET', '$SECRET_HASH', 'Server', true)
ON CONFLICT (_id) DO UPDATE SET "secretKey" = EXCLUDED."secretKey", "secretKeyHash" = EXCLUDED."secretKeyHash", "isEnabled" = true;
SQL

echo "== POST /otlp/v1/logs (production ingest path)"
RESP="$(curl -sS -w '\n%{http_code}' -X POST http://127.0.0.1:3002/otlp/v1/logs \
  -H "x-oneuptime-token: $SECRET" -H 'Content-Type: application/json' \
  -d '{"resourceLogs":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"hd-e2e"}}]},"scopeLogs":[{"scope":{},"logRecords":[
    {"timeUnixNano":"1704067200000000000","severityNumber":9,"severityText":"INFO","body":{"stringValue":"hotdata pipeline ingest one"},"attributes":[{"key":"region","value":{"stringValue":"eu-west-1"}},{"key":"user.id","value":{"intValue":"42"}}]},
    {"timeUnixNano":"1704067260000000000","severityNumber":17,"severityText":"ERROR","body":{"stringValue":"hotdata pipeline ingest two"},"attributes":[{"key":"k8s.namespace","value":{"stringValue":"prod"}},{"key":"region","value":{"stringValue":"us-east-1"}}]}
  ]}]}]}')"
echo "ingest response: $RESP"
CODE="$(printf '%s' "$RESP" | tail -n 1)"
case "$CODE" in 200|201|202|204) ;; *) echo "INGEST FAILED http=$CODE"; exit 13;; esac

echo "== wait for ingest flush + read back from Hotdata (poll)"
python3 - <<PY
import json, os, time, urllib.request, urllib.error
key = os.environ["HOTDATA_API_KEY"]; ws = os.environ["HOTDATA_WORKSPACE_ID"]; db = os.environ["HOTDATA_DATABASE_ID"]
# Unique body markers: reruns against the same Neon/Hotdata keep old rows.
sql = "SELECT _id, body, attributes FROM logitemv3 WHERE projectId = '$PROJECT_ID' AND body LIKE '%hotdata pipeline ingest%' ORDER BY timeUnixNano"
rows = []
for attempt in range(18):
    body = json.dumps({"sql": sql, "dialect": "clickhouse", "params": {}}).encode()
    req = urllib.request.Request("https://api.hotdata.dev/v1/query", data=body, method="POST")
    req.add_header("Authorization", f"Bearer {key}")
    req.add_header("X-Workspace-Id", ws); req.add_header("X-Database-Id", db)
    req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=90) as r:
            data = json.loads(r.read())
    except urllib.error.HTTPError as e:
        print("HTTP", e.code, e.read()[:600]); raise SystemExit(10)
    rows = data.get("rows", [])
    print(f"attempt {attempt}: {len(rows)} rows")
    if len(rows) >= 2:
        break
    time.sleep(5)
print("rows:", rows)
assert len(rows) >= 2, "expected the two ingested logs"
flats = [json.dumps(r) for r in rows]
assert any("eu-west-1" in f and "42" in f for f in flats), flats
assert any("prod" in f and "us-east-1" in f for f in flats), flats
print("READBACK OK")
PY

echo "== POST /otlp/v1/metrics + /otlp/v1/traces (production ingest path)"
RESP="$(curl -sS -w '\n%{http_code}' -X POST http://127.0.0.1:3002/otlp/v1/metrics \
  -H "x-oneuptime-token: $SECRET" -H 'Content-Type: application/json' \
  -d '{"resourceMetrics":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"hd-e2e"}}]},"scopeMetrics":[{"scope":{},"metrics":[{"name":"hd.e2e.gauge","gauge":{"dataPoints":[{"timeUnixNano":"1704067200000000000","asInt":"7","attributes":[{"key":"region","value":{"stringValue":"eu-west-1"}}]}]}}]}]}]}')"
echo "metrics ingest response: $RESP"
CODE="$(printf '%s' "$RESP" | tail -n 1)"
case "$CODE" in 200|201|202|204) ;; *) echo "METRICS INGEST FAILED http=$CODE"; exit 14;; esac

RESP="$(curl -sS -w '\n%{http_code}' -X POST http://127.0.0.1:3002/otlp/v1/traces \
  -H "x-oneuptime-token: $SECRET" -H 'Content-Type: application/json' \
  -d '{"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"hd-e2e"}}]},"scopeSpans":[{"scope":{},"spans":[{"traceId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","spanId":"bbbbbbbbbbbbbbbb","name":"hd-e2e-span","kind":1,"startTimeUnixNano":"1704067200000000000","endTimeUnixNano":"1704067201000000000","attributes":[{"key":"region","value":{"stringValue":"eu-west-1"}}]}]}]}]}')"
echo "traces ingest response: $RESP"
CODE="$(printf '%s' "$RESP" | tail -n 1)"
case "$CODE" in 200|201|202|204) ;; *) echo "TRACES INGEST FAILED http=$CODE"; exit 15;; esac

echo "== read back metrics + traces from Hotdata (poll)"
python3 - <<PY
import json, os, time, urllib.request, urllib.error
key = os.environ["HOTDATA_API_KEY"]; ws = os.environ["HOTDATA_WORKSPACE_ID"]; db = os.environ["HOTDATA_DATABASE_ID"]
def query(sql):
    body = json.dumps({"sql": sql, "dialect": "clickhouse", "params": {}}).encode()
    req = urllib.request.Request("https://api.hotdata.dev/v1/query", data=body, method="POST")
    req.add_header("Authorization", f"Bearer {key}")
    req.add_header("X-Workspace-Id", ws); req.add_header("X-Database-Id", db)
    req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=90) as r:
            return json.loads(r.read()).get("rows", [])
    except urllib.error.HTTPError as e:
        print("HTTP", e.code, e.read()[:600]); raise SystemExit(10)
def poll(sql, needle, label):
    for attempt in range(18):
        rows = query(sql)
        print(f"{label} attempt {attempt}: {len(rows)} rows")
        if any(needle in json.dumps(r) for r in rows):
            print(f"{label} READBACK OK:", json.dumps(rows)[:400]); return
        time.sleep(5)
    raise SystemExit(f"{label} READBACK FAILED for {sql}")
poll("SELECT * FROM metricitemv3 WHERE projectId = '$PROJECT_ID'", "hd.e2e.gauge", "metrics")
poll("SELECT * FROM spanitemv3 WHERE projectId = '$PROJECT_ID'", "hd-e2e-span", "traces")
print("METRICS+TRACES READBACK OK")
PY
echo "HOTDATA E2E PASSED"
grep -iE "error|refus" /tmp/oneuptime.log | tail -n 20 || true
