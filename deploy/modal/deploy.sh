#!/usr/bin/env bash
# Deploy the OneUptime Modal app from the Cloudflare registry image
# (.rwx/deploy.yml publish task pushes it).
#   CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID, MODAL_TOKEN_ID/SECRET set;
#   $1 = image tag (commit sha, 12 chars)
set -euo pipefail
tag=${1:?image tag}
pw=$(cd /tmp && npx -y wrangler@latest containers registries credentials registry.cloudflare.com --pull --expiration-minutes 120 | head -1)
modal secret create cf-registry REGISTRY_USERNAME=v1 REGISTRY_PASSWORD="$pw" --force >/dev/null
ONEUPTIME_IMAGE="registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/oneuptime-modal:$tag" modal deploy "$(dirname "$0")/app.py"
