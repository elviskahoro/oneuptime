#!/usr/bin/env bash
# Deploy the OneUptime Modal app from the Cloudflare registry image
# (.rwx/deploy.yml publish task pushes it).
#   CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID, MODAL_TOKEN_ID/SECRET set;
#   $1 = image tag (commit sha, 12 chars)
set -euo pipefail
tag=${1:?image tag}
modal_dir="$(dirname "$0")"
# shellcheck source=hotdata-only.env.sh
source "$modal_dir/hotdata-only.env.sh"
# shellcheck source=export-vault-env.sh
source "$modal_dir/export-vault-env.sh"
pw=$(cd /tmp && npx -y wrangler@latest containers registries credentials registry.cloudflare.com --pull --expiration-minutes 120 | head -1)
modal secret create cf-registry REGISTRY_USERNAME=v1 REGISTRY_PASSWORD="$pw" --force >/dev/null
# Keep Modal's runtime config aligned with RWX e2e/deploy secrets (same Neon +
# Hotdata project). deploy.yml passes these when present.
if [[ -f "$modal_dir/refresh-oneuptime-secret.sh" ]]; then
  bash "$modal_dir/refresh-oneuptime-secret.sh"
fi
app_py="$modal_dir/app.py"
image_ref="registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/oneuptime-modal:$tag"
export ONEUPTIME_IMAGE="$image_ref"
export MODAL_WEB_MIN_CONTAINERS="${MODAL_WEB_MIN_CONTAINERS:-0}"
origin="${ONEUPTIME_ORIGIN:-https://elviskahoro--oneuptime-web.us-east.modal.run}"
export ONEUPTIME_ORIGIN="$origin"

# Cold-start modal-redis before rolling web (web also wakes it in _runtime_env).
modal run "$app_py"::_wake_valkey_cli || true

# Helm-style: migrate job first (idempotent), then roll web/OtlpGrpc.
if [[ "${SKIP_DB_MIGRATE:-}" != 1 && "${SKIP_DB_MIGRATE:-}" != true ]]; then
  modal run "$app_py"::run_db_migrate
fi
# Modal skips deploy when app.py is unchanged; secret updates still need a
# redeploy so containers pick up refreshed env (e.g. TELEMETRY_WRITER_URL).
stamp="${tag}-$(date +%s)"
sed -i "s/^MODAL_DEPLOY_STAMP = .*/MODAL_DEPLOY_STAMP = \"${stamp}\"/" "$app_py"
ONEUPTIME_IMAGE="$image_ref" MODAL_WEB_MIN_CONTAINERS="$MODAL_WEB_MIN_CONTAINERS" modal deploy "$app_py"

if [[ "${SKIP_WAIT_READY:-}" != 1 && "${SKIP_WAIT_READY:-}" != true ]]; then
  bash "$modal_dir/wait-ready.sh" "$origin"
fi
