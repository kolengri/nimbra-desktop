#!/usr/bin/env bash
# Switch desktop Cargo between a checked copy of ../core and the checked release.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  on) mode=local ;;
  off) mode=release ;;
  status) exec node mail-oauth/cargo-config.mjs "$PWD" status ;;
  *) echo 'Usage: scripts/local-core.sh on|off|status' >&2; exit 2 ;;
esac
mail-oauth/prepare-core.sh "$mode"
# A local path dependency and the pinned git source have different lockfile entries.
cargo metadata --format-version 1 --filter-platform "$(rustc -vV | sed -n 's/^host: //p')" >/dev/null
echo "Desktop engine: $mode"
