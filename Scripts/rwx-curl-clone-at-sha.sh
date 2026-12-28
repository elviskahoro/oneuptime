#!/usr/bin/env bash
# Run rwx-clone-at-sha.sh from GitHub raw when the repo is not checked out yet.
set -euo pipefail
SHA=${SHA:?}
curl -fsSL "https://raw.githubusercontent.com/elviskahoro/oneuptime/${SHA}/Scripts/rwx-clone-at-sha.sh" \
  | SHA="$SHA" bash -s -- "$@"