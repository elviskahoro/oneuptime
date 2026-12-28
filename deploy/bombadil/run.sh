#!/usr/bin/env bash
# Run Bombadil against the Modal deployment (see README.md).
# Env: ORIGIN (default the Modal URL), TIME_LIMIT (default 2m).
set -uo pipefail
cd "$(dirname "$0")"
origin="${ORIGIN:-https://elviskahoro--oneuptime-web.us-east.modal.run}"
out="${OUT:-${RWX_ARTIFACTS:-$PWD/bombadil-output}}"
read -r -a extra <<<"${BOMBADIL_ARGS:---headless --no-sandbox}"
mkdir -p "$out"
# Cold boots take ~3 min (migrations + Hotdata schema sync gates /status/ready).
echo "warming $origin ..."
for i in $(seq 1 30); do
  code=$(curl -s -o /dev/null -w '%{http_code}' -m 30 "$origin/status/ready" || true)
  [ "$code" = 200 ] && break
  sleep 10
done
echo "ready check: $code"
[ -d node_modules ] || npm install --no-audit --no-fund
exec bombadil browser test "${extra[@]}" --output-path="$out/ui" --output-path-overwrite \
  --time-limit="${TIME_LIMIT:-2m}" "$origin/status" specification.ts
