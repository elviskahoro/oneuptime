#!/usr/bin/env bash
# Export ENCRYPTION_SECRET and ONEUPTIME_SECRET for Modal / OneUptime runtime.
# Values may already be in the environment under other names (e.g. Infisical
# ONEUPTIME_ENCRYPTION_SECRET / ONEUPTIME_CLUSTER_SECRET, matching ONEUPTIME_NEON_*).
# Optional: INFISICAL_TOKEN + INFISICAL_PROJECT_ID fetch missing keys from Infisical.
set -euo pipefail

_pick() {
  local v name
  for name in "$@"; do
    v="${!name-}"
    if [[ -n "$v" ]]; then
      printf '%s' "$v"
      return 0
    fi
  done
  return 1
}

if [[ -z "${ENCRYPTION_SECRET:-}" ]]; then
  if v="$(_pick ONEUPTIME_ENCRYPTION_SECRET ENCRYPTION_SECRET_KEY)"; then
    export ENCRYPTION_SECRET="$v"
  fi
fi

if [[ -z "${ONEUPTIME_SECRET:-}" ]]; then
  if v="$(_pick ONEUPTIME_CLUSTER_SECRET ONEUPTIME_CLUSTER_KEY ONEUPTIME_APP_SECRET)"; then
    export ONEUPTIME_SECRET="$v"
  fi
fi

if [[ -n "${ENCRYPTION_SECRET:-}" && -n "${ONEUPTIME_SECRET:-}" ]]; then
  return 0 2>/dev/null || exit 0
fi

token="${INFISICAL_TOKEN:-}"
[[ -z "$token" ]] && return 0 2>/dev/null || exit 0

project_id="${INFISICAL_PROJECT_ID:-${INFISICAL_PROJECT_ID_AI:-7b77cfdf-80b0-4cc1-9705-f51a11ce5a53}}"
env_name="${INFISICAL_ENV:-dev}"
enc_key="${INFISICAL_SECRET_KEY_ENCRYPTION:-ONEUPTIME_ENCRYPTION_SECRET}"
cluster_key="${INFISICAL_SECRET_KEY_ONEUPTIME:-ONEUPTIME_CLUSTER_SECRET}"

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
http_code=$(curl -sS -o "$tmp" -w '%{http_code}' \
  -H "Authorization: Bearer ${token}" \
  "https://app.infisical.com/api/v4/secrets?environment=${env_name}&projectId=${project_id}&secretPath=%2F&recursive=true")
if [[ "$http_code" != "200" ]]; then
  message=$(python3 -c "import json; d=json.load(open('$tmp')); print(d.get('message', http_code))" 2>/dev/null || echo "$http_code")
  echo "resolve-oneuptime-runtime-secrets: Infisical API failed: $message" >&2
  return 1 2>/dev/null || exit 1
fi

eval "$(INFIS_JSON_FILE="$tmp" ENC_KEY="$enc_key" CLUSTER_KEY="$cluster_key" python3 <<'PY'
import json, os, shlex

with open(os.environ["INFIS_JSON_FILE"], encoding="utf-8") as f:
    data = json.load(f)

by_key = {s.get("secretKey"): s.get("secretValue", "") for s in data.get("secrets", [])}

def pick(*candidates):
    for name in candidates:
        if not name:
            continue
        val = by_key.get(name)
        if val:
            return name, val
    return None, None

enc_candidates = os.environ["ENC_KEY"].split(",")
clus_candidates = os.environ["CLUSTER_KEY"].split(",")

_, enc = pick(*enc_candidates)
_, clus = pick(*clus_candidates)

if not enc:
    raise SystemExit(
        "missing Infisical encryption key; tried: " + ", ".join(enc_candidates)
    )
if not clus:
    raise SystemExit(
        "missing Infisical cluster key; tried: " + ", ".join(clus_candidates)
    )

print(f"export ENCRYPTION_SECRET={shlex.quote(enc)}")
print(f"export ONEUPTIME_SECRET={shlex.quote(clus)}")
PY
)"