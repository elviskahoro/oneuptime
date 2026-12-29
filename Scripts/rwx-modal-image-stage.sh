#!/usr/bin/env bash
# Stage /tmp/stage for Modal: build the oneuptime binary and optionally frontends.
# Used by .rwx/deploy.yml (full) and .rwx/deploy-rust.yml (Rust-only, reuses cached usr/src).
set -euo pipefail

SHA="${SHA:?set SHA}"
STAGE_ROOT="${STAGE_ROOT:-/tmp/stage}"
SKIP_FRONTENDS="${RWX_SKIP_FRONTENDS:-0}"

clone_paths=(rust .rwx Scripts)
want_skip=false
if [[ "$SKIP_FRONTENDS" == 1 || "$SKIP_FRONTENDS" == true || "$SKIP_FRONTENDS" == yes ]]; then
  want_skip=true
fi
if $want_skip && [[ -d "$STAGE_ROOT/usr/src/app" ]]; then
  echo "rwx-modal-image-stage: skipping frontends (reusing $STAGE_ROOT/usr/src from tool-cache)"
elif $want_skip; then
  echo "rwx-modal-image-stage: tool-cache miss on usr/src; building frontends once (later runs skip this)" >&2
  want_skip=false
  clone_paths+=(packages)
else
  clone_paths+=(packages)
fi

export PATH="$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$HOME/.cargo/bin:$PATH"
export RUSTUP_AUTO_SELF_UPDATE=disable

curl -fsSL "https://raw.githubusercontent.com/elviskahoro/oneuptime/${SHA}/Scripts/rwx-clone-at-sha.sh" \
  | SHA="$SHA" bash -s -- /tmp/src "${clone_paths[@]}"

cd /tmp/src/rust
export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/sccache}"
export RUSTC_WRAPPER="${RUSTC_WRAPPER:-sccache}"
export RUSTFLAGS="${RUSTFLAGS:--C link-arg=-fuse-ld=mold}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/cargo-target}"

time cargo build --profile ci -p oneuptime
sccache --show-stats 2>/dev/null | grep -E 'Cache hits|Cache misses|requests' | head -5 || true

mkdir -p "$STAGE_ROOT/opt/oneuptime"
sudo mkdir -p /opt/oneuptime
cp "$CARGO_TARGET_DIR/ci/oneuptime" "$STAGE_ROOT/opt/oneuptime/oneuptime"
sudo cp "$CARGO_TARGET_DIR/ci/oneuptime" /opt/oneuptime/oneuptime
chmod +x "$STAGE_ROOT/opt/oneuptime/oneuptime"
sudo chmod +x /opt/oneuptime/oneuptime
ldd "$STAGE_ROOT/opt/oneuptime/oneuptime" || true
"$STAGE_ROOT/opt/oneuptime/oneuptime" --help | head -n 5 || true

if [[ "$SKIP_FRONTENDS" != 1 && "$SKIP_FRONTENDS" != true && "$SKIP_FRONTENDS" != yes ]]; then
  cd /tmp/src
  export DEBIAN_FRONTEND=noninteractive
  curl -fsSL https://deb.nodesource.com/setup_26.x | sudo -E bash -
  sudo apt-get install -y -qq nodejs python3 make g++ >/dev/null
  sudo node Scripts/Docker/UpdateNpmCli.js
  export GIT_SHA="$SHA" STAGE_ROOT
  time bash Scripts/modal-build-frontends.sh
fi

rm -rf /tmp/src
echo "$STAGE_ROOT" >"$RWX_IMAGE/workspace"