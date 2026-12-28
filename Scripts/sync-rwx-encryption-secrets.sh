#!/usr/bin/env bash
# Push encryption-secret / oneuptime-secret to the RWX default vault.
# Reads values from the environment (ONEUPTIME_ENCRYPTION_SECRET, etc.) or
# Infisical via INFISICAL_TOKEN. Does not print secret values.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=/dev/null
source "$repo_root/Scripts/resolve-oneuptime-runtime-secrets.sh"

if [[ -z "${ENCRYPTION_SECRET:-}" || -z "${ONEUPTIME_SECRET:-}" ]]; then
  echo "sync-rwx-encryption-secrets: set ONEUPTIME_ENCRYPTION_SECRET and ONEUPTIME_CLUSTER_SECRET (or ENCRYPTION_SECRET / ONEUPTIME_SECRET), or INFISICAL_TOKEN" >&2
  exit 1
fi

rwx_file=$(mktemp)
trap 'rm -f "$rwx_file"' EXIT
printf 'encryption-secret=%s\noneuptime-secret=%s\n' \
  "$ENCRYPTION_SECRET" "$ONEUPTIME_SECRET" >"$rwx_file"

if [[ -z "${RWX_ACCESS_TOKEN:-}" ]]; then
  RWX_ACCESS_TOKEN="${RWX_ACCESS_TOKEN_SANHEDRINTECH:-${RWX_ACCESS_TOKEN_ELVISKAHORO:-}}"
  export RWX_ACCESS_TOKEN
fi
: "${RWX_ACCESS_TOKEN:?RWX_ACCESS_TOKEN unset}"

rwx vaults secrets set --vault default --file "$rwx_file"
echo "sync-rwx-encryption-secrets: RWX default vault updated"