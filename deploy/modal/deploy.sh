#!/usr/bin/env bash
# Deploy the OneUptime Modal app from the GHCR image (skopeo-copied from
# the RWX-built image; see README).
#   GHCR_TOKEN (write:packages), MODAL_TOKEN_ID/SECRET set;
#   $1 = image tag (commit sha, 12 chars)
set -euo pipefail
tag=${1:?image tag}
modal secret create ghcr-registry REGISTRY_USERNAME=elviskahoro REGISTRY_PASSWORD="${GHCR_TOKEN:?}" --force >/dev/null
ONEUPTIME_IMAGE="ghcr.io/elviskahoro/oneuptime-modal:$tag" modal deploy "$(dirname "$0")/app.py"
