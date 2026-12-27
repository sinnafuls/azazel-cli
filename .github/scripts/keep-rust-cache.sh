#!/usr/bin/env bash
# Dates everything in target/ alike, so that cargo sees no file newer than what was built from it.
#   keep-rust-cache.sh restored   the present time, after a cache was restored
#   keep-rust-cache.sh save       ten years ahead, before it is saved (why: .github/actions/rust-cache)
set -euo pipefail
case ${1:?usage: keep-rust-cache.sh restored|save} in
  restored) stamp=$(date +%Y%m%d%H%M) ;;
  save) stamp=$(($(date +%Y) + 10))01010000 ;;
  *) echo "unknown: $1" >&2; exit 2 ;;
esac
[ -d target ] || exit 0
find target -exec touch -t "$stamp" {} +
