#!/usr/bin/env bash
# Build Community Dashboard static files for the Modal image (same outputs as
# rust/Dockerfile.app frontends stage). Writes a /usr/src tree under STAGE_ROOT.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
STAGE_ROOT="${STAGE_ROOT:-/tmp/stage}"
STAGE_USR_SRC="$STAGE_ROOT/usr/src"
GIT_SHA="${GIT_SHA:-${SHA:-unknown}}"
export PRODUCTION=true
export GIT_SHA
export npm_config_cache="${NPM_CACHE_DIR:-$HOME/.cache/npm-modal}"
export npm_config_foreground_scripts=true
export PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1

APP_VERSION="${APP_VERSION:-$(node -p "require('$REPO_ROOT/packages/App/package.json').version")}"
export APP_VERSION

mkdir -p "$STAGE_USR_SRC/DataSecurityModel"
node "$REPO_ROOT/Scripts/Docker/FetchDataSecurityModel.js" \
  --manifest "$REPO_ROOT/rust/crates/ou-data-classifier/src/ner_model/name_address_model.json" \
  --directory "$STAGE_USR_SRC/DataSecurityModel"

cd "$REPO_ROOT/packages/Common"
npm ci --prefer-offline
node "$REPO_ROOT/packages/Common/Scripts/build-mermaid-browser.js"
node "$REPO_ROOT/packages/Common/UI/esbuild-precompress.js" --write \
  "$REPO_ROOT/packages/Common/Static/Vendor" \
  "$REPO_ROOT/packages/Common/Static/Brand" \
  "$REPO_ROOT/packages/Common/build/mermaid-browser"

cd "$REPO_ROOT/packages/App"
npm ci --prefer-offline

for feat in Accounts Dashboard AdminDashboard StatusPage PublicDashboard BrowserRecorder; do
  cd "$REPO_ROOT/packages/App/FeatureSet/$feat"
  npm ci --prefer-offline
done

cd "$REPO_ROOT/packages/App"
npm run build-frontends:prod
node "$REPO_ROOT/packages/Common/UI/esbuild-precompress.js" --check \
  FeatureSet/Accounts/public/dist \
  FeatureSet/Dashboard/public/dist \
  FeatureSet/AdminDashboard/public/dist \
  FeatureSet/StatusPage/public/dist \
  FeatureSet/PublicDashboard/public/dist
node "$REPO_ROOT/packages/Common/UI/esbuild-precompress.js" --write \
  FeatureSet/BrowserRecorder/public/dist
npm run build-docs-css
node "$REPO_ROOT/packages/Common/UI/esbuild-precompress.js" --write \
  FeatureSet/Docs/Static \
  FeatureSet/Docs/build/tailwind \
  FeatureSet/APIReference/build/tailwind

# rust/Dockerfile.app: run from packages/App so Node does not pick up the repo
# root package.json ("type": "module"), which breaks render-pages.js (CJS).
cd "$REPO_ROOT/packages/App"
cp "$REPO_ROOT/rust/crates/ou-app/frontend/render-pages.js" ./render-pages.js
node -r ts-node/register/transpile-only render-pages.js .

_stage_copy() {
  local src="$1"
  local rel="$2"
  mkdir -p "$STAGE_USR_SRC/$(dirname "$rel")"
  cp -a "$src" "$STAGE_USR_SRC/$rel"
}

APP="$REPO_ROOT/packages/App"
COMMON="$REPO_ROOT/packages/Common"

_stage_copy "$APP/FeatureSet/Accounts/public" "app/FeatureSet/Accounts/public"
_stage_copy "$APP/FeatureSet/Accounts/views" "app/FeatureSet/Accounts/views"
_stage_copy "$APP/FeatureSet/Dashboard/public" "app/FeatureSet/Dashboard/public"
_stage_copy "$APP/FeatureSet/Dashboard/views" "app/FeatureSet/Dashboard/views"
_stage_copy "$APP/FeatureSet/AdminDashboard/public" "app/FeatureSet/AdminDashboard/public"
_stage_copy "$APP/FeatureSet/AdminDashboard/views" "app/FeatureSet/AdminDashboard/views"
_stage_copy "$APP/FeatureSet/StatusPage/public" "app/FeatureSet/StatusPage/public"
_stage_copy "$APP/FeatureSet/StatusPage/views" "app/FeatureSet/StatusPage/views"
_stage_copy "$APP/FeatureSet/PublicDashboard/public" "app/FeatureSet/PublicDashboard/public"
_stage_copy "$APP/FeatureSet/PublicDashboard/views" "app/FeatureSet/PublicDashboard/views"
_stage_copy "$APP/FeatureSet/BrowserRecorder/public" "app/FeatureSet/BrowserRecorder/public"
_stage_copy "$APP/FeatureSet/Docs/Content" "app/FeatureSet/Docs/Content"
_stage_copy "$APP/FeatureSet/Docs/Locales" "app/FeatureSet/Docs/Locales"
_stage_copy "$APP/FeatureSet/Docs/Static" "app/FeatureSet/Docs/Static"
_stage_copy "$APP/FeatureSet/Docs/build" "app/FeatureSet/Docs/build"
_stage_copy "$APP/FeatureSet/Docs/nav.json" "app/FeatureSet/Docs/nav.json"
_stage_copy "$APP/FeatureSet/APIReference/Locales" "app/FeatureSet/APIReference/Locales"
_stage_copy "$APP/FeatureSet/APIReference/Static" "app/FeatureSet/APIReference/Static"
_stage_copy "$APP/FeatureSet/APIReference/build" "app/FeatureSet/APIReference/build"
_stage_copy "$COMMON/Static" "Common/Static"
_stage_copy "$COMMON/build/mermaid-browser" "Common/build/mermaid-browser"

echo "modal-build-frontends: staged $(du -sh "$STAGE_USR_SRC" | cut -f1) under $STAGE_USR_SRC"