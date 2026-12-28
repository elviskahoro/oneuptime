#!/usr/bin/env bash
# Shallow clone of elviskahoro/oneuptime at one commit with sparse paths.
# Never downloads full git history. Usage:
#   SHA=<commit> bash Scripts/rwx-clone-at-sha.sh /tmp/src rust packages Scripts
set -euo pipefail

DEST=${1:?dest directory}
shift
SHA=${SHA:-}
if [[ -z "$SHA" ]]; then
  echo "rwx-clone-at-sha: set SHA" >&2
  exit 1
fi
if [[ $# -lt 1 ]]; then
  echo "rwx-clone-at-sha: pass at least one sparse-checkout path" >&2
  exit 1
fi

rm -rf "$DEST"
mkdir -p "$DEST"
cd "$DEST"
git init -q
git remote add origin https://github.com/elviskahoro/oneuptime.git
git sparse-checkout init --cone
git sparse-checkout set "$@"
git fetch -q --depth 1 --filter=blob:none origin "$SHA"
git checkout -q FETCH_HEAD
echo "rwx-clone-at-sha: $(git rev-parse --short HEAD) sparse paths: $*"